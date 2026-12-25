#!/usr/bin/env bash
# Usage: check.sh [--full]
# --full adds the tests that need PostgreSQL, Redis and Google Chrome, and builds the image. It needs Docker.
set -euo pipefail
cd "$(dirname "$0")/.."

die() { echo "$*" >&2; exit 1; }

full=false
case "${1:-}" in
  "") ;;
  --full) full=true ;;
  *) die "usage: check.sh [--full]" ;;
esac

tools=(cargo pnpm helm openssl)
if $full; then tools+=(docker); fi
for tool in "${tools[@]}"; do
  command -v "$tool" >/dev/null || die "missing required tool: $tool"
done
if $full; then
  docker info >/dev/null 2>&1 || die "Docker is not running"
  command -v google-chrome google-chrome-stable >/dev/null ||
    [ -x "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" ] || die "missing Google Chrome"
fi

work="$(mktemp -d)"
postgres="kauth-check-postgres-$$"
redis="kauth-check-redis-$$"
clean() {
  jobs -p | xargs kill 2>/dev/null || true
  if $full; then docker rm -fv "$postgres" "$redis" >/dev/null 2>&1 || true; fi
  rm -rf "$work"
}
trap clean EXIT

rust() {
  cargo fmt --check
  cargo clippy --all-targets --locked -- -D warnings
  cargo test --locked
}

web() {
  pnpm --dir web install --frozen-lockfile
  pnpm --dir web lint
  pnpm --dir web typecheck
  pnpm --dir web test
  pnpm --dir web build
  scripts/check-web-assets.sh
  pnpm --dir examples/web-client install --frozen-lockfile
  pnpm --dir examples/web-client typecheck
  pnpm --dir examples/web-client test
}

# The servers the chart ships, over TLS. The certificate names only localhost: a test connects by address
# and expects a refusal.
servers() {
  local password tls="$work/tls"
  password="$(openssl rand -hex 16)"
  image_of() { sed -n "s/^ *image: \($1:.*\)$/\1/p" deploy/helm/kauth/values.yaml; }
  mkdir "$tls"
  openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=kauth check CA" \
    -keyout "$work/ca.key" -out "$tls/ca.crt" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
    -keyout "$tls/tls.key" -out "$work/tls.csr" 2>/dev/null
  printf 'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n' >"$work/ext"
  openssl x509 -req -in "$work/tls.csr" -CA "$tls/ca.crt" -CAkey "$work/ca.key" -CAcreateserial \
    -days 1 -extfile "$work/ext" -out "$tls/tls.crt" 2>/dev/null

  # Each server gets its own copy of the key, because it refuses or cannot read one of another user.
  docker run -d --name "$postgres" -p 127.0.0.1::5432 -v "$tls:/tls:ro" -e POSTGRES_PASSWORD="$password" \
    --entrypoint sh "$(image_of postgres)" -c \
    'install -o postgres -m 600 /tls/tls.key /tls/tls.crt /var/lib/ && exec docker-entrypoint.sh postgres \
      -c ssl=on -c ssl_cert_file=/var/lib/tls.crt -c ssl_key_file=/var/lib/tls.key \
      -c max_connections=300 -c fsync=off' >/dev/null
  docker run -d --name "$redis" -p 127.0.0.1::6379 -v "$tls:/tls:ro" \
    --entrypoint sh "$(image_of redis)" -c \
    'install -o redis -m 600 /tls/tls.key /tls/tls.crt /tls/ca.crt /var/lib/ && exec docker-entrypoint.sh redis-server \
      --port 0 --tls-port 6379 --tls-cert-file /var/lib/tls.crt --tls-key-file /var/lib/tls.key \
      --tls-ca-cert-file /var/lib/ca.crt --tls-auth-clients no --save ""' >/dev/null

  local postgres_address redis_address
  postgres_address="$(docker port "$postgres" 5432)"
  redis_address="$(docker port "$redis" 6379)"
  export KAUTH_DEPENDENCY_CA_FILE="$tls/ca.crt"
  export KAUTH_TEST_DATABASE_ADMIN_URL="postgres://postgres:$password@localhost:${postgres_address##*:}/postgres?sslmode=verify-full&sslrootcert=$tls/ca.crt"
  export KAUTH_TEST_REDIS_URL="rediss://localhost:${redis_address##*:}"

  # Over TCP: the first start of PostgreSQL also runs a temporary server that only has a socket.
  local _
  for _ in $(seq 60); do
    if docker exec "$postgres" pg_isready -q -h 127.0.0.1 &&
      [ "$(docker exec "$redis" redis-cli --tls --cacert /var/lib/ca.crt -h localhost ping 2>/dev/null)" = PONG ]; then
      return
    fi
    sleep 1
  done
  docker logs "$postgres" 2>&1 | tail -n 20 >&2
  docker logs "$redis" 2>&1 | tail -n 20 >&2
  die "PostgreSQL or Redis did not start"
}

failed=false
finish() {
  if wait "$2"; then echo "ok    $1"; else
    failed=true
    echo "FAIL  $1"
    cat "$work/$1.log"
  fi
}

rust >"$work/rust.log" 2>&1 & rust_pid=$!
web >"$work/web.log" 2>&1 & web_pid=$!
scripts/check-chart.sh >"$work/chart.log" 2>&1 & chart_pid=$!
finish chart "$chart_pid"
finish web "$web_pid"
finish rust "$rust_pid"
if $failed; then exit 1; fi

if $full; then
  servers
  # Every browser test but one is named chrome_*. The two filters together run every ignored test.
  cargo test --locked --no-fail-fast -- --ignored --skip chrome_ >"$work/fixtures.log" 2>&1 & fixtures_pid=$!
  cargo test --locked --no-fail-fast -- --ignored chrome_ >"$work/chrome.log" 2>&1 & chrome_pid=$!
  finish fixtures "$fixtures_pid"
  finish chrome "$chrome_pid"
  if $failed; then exit 1; fi
  # After the tests, because some of them have short deadlines.
  docker build --quiet --tag kauth:check . >/dev/null
  echo "ok    image"
fi
echo "all checks passed"
