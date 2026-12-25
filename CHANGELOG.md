# Changelog

All notable changes to Kauth are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Add every notable change under `Unreleased`. To release, rename that section to
`[X.Y.Z] - YYYY-MM-DD`, open a new empty `Unreleased`, set the same version in `Cargo.toml`,
`Cargo.lock`, `web/package.json` and `appVersion` in `deploy/helm/kauth/Chart.yaml`, run
`scripts/check.sh --full`, commit, and push the tag `vX.Y.Z`. The image is not built when any version
disagrees. The workflow runs no tests.

A change to the chart alone raises only `version` in `Chart.yaml`: no new application version and no tag.

## [Unreleased]

### Changed

- Chart 0.1.1 no longer requires `image.digest`. Without it, the image tag is the chart's `appVersion`.
- Chart 0.1.2 adds `ingress.enabled`. Set it to `false` to install without an `Ingress`.

## [0.1.0] - 2026-12-25

### Added

- Sign-in with passkeys only, with user verification. There are no passwords.
- First administrator created at installation, with a one-time code in a Secret. Enrollment codes and
  last-administrator recovery from the command line.
- Console for accounts, groups, applications, sessions and security events.
- Personal page to add, rename and remove passkeys.
- OpenID Connect provider: authorization code flow with PKCE S256, discovery and signed ID tokens.
- Access to each application by group. Without an allowed group, nobody can enter.
- Audit trail of security events.
- Management API described in `openapi.json`.
- Light and dark themes with one button to switch.
- Helm chart for Kubernetes. It runs its own PostgreSQL and Redis unless you name your own, always over
  verified TLS.
