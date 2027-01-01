#!/usr/bin/env bash
# Usage: check-web-assets.sh [dist-dir] [extra-canary ...]
set -euo pipefail

dist="${1:-$(dirname "$0")/../web/dist}"
shift || true

pages=(index.html enroll.html console.html passkeys.html groups.html applications.html audit.html themes.html denied.html invalid-request.html sign-out.html login-sign-in.html login-denied.html login-preview-sign-in.html login-preview-denied.html)
for page in "${pages[@]}"; do
  if [ ! -f "$dist/$page" ]; then
    echo "missing $dist/$page; run pnpm build first" >&2
    exit 2
  fi
done

forbidden=(
  'postgres://' 'postgresql://' 'redis://' 'rediss://'
  'KAUTH_[A-Z_]*=' 'KAUTH_PUBLIC_URL' 'KAUTH_DATABASE_URL' 'KAUTH_REDIS_URL' 'KAUTH_SIGNING_KEY'
  'sourceMappingURL' '\.env' '\.invalid' 'CANARY'
)
forbidden+=("$@")

status=0
for pattern in "${forbidden[@]}"; do
  if grep -rEl -- "$pattern" "$dist" >/dev/null; then
    echo "forbidden pattern '$pattern' found in:" >&2
    grep -rEl -- "$pattern" "$dist" >&2
    status=1
  fi
done

if find "$dist" -name '*.map' | grep -q .; then
  echo "source maps present in $dist" >&2
  status=1
fi

for page in "${pages[@]}"; do
  if grep -Eq 'https?://' "$dist/$page"; then
    echo "absolute URL in $page" >&2
    status=1
  fi
done

[ "$status" -eq 0 ] && echo "web assets clean"
exit "$status"
