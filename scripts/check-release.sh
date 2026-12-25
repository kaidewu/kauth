#!/usr/bin/env bash
# Prints the version of a release tag, once every file that names the version agrees with it.
# Usage: check-release.sh v1.2.3
set -euo pipefail
cd "$(dirname "$0")/.."

die() { echo "$*" >&2; exit 1; }

[[ ${1:-} =~ ^v([0-9]+\.[0-9]+\.[0-9]+)$ ]] || die "the tag must look like v1.2.3"
version="${BASH_REMATCH[1]}"

grep -qxF "version = \"$version\"" Cargo.toml || die "Cargo.toml is not at $version"
grep -qF "\"version\": \"$version\"" web/package.json || die "web/package.json is not at $version"
grep -qxF "appVersion: \"$version\"" deploy/helm/kauth/Chart.yaml || die "Chart.yaml appVersion is not $version"
grep -qE "^## \[${version//./\\.}\] - [0-9]{4}-[0-9]{2}-[0-9]{2}$" CHANGELOG.md ||
  die "CHANGELOG.md has no dated section for $version"

echo "$version"
