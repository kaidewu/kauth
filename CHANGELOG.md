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

## [0.5.0] - 2027-01-01

### Changed

- **Version 0.4.0 does not start on a database that this version has used.** Back it up before you upgrade.

### Added

- Login themes: each application, or all of them by default, can show its own sign-in and access denied pages. Five are built in: Nostromo (the page as it was), Graphite, Poster, Orchard and Ridge.
- A `Themes` page and its management API to duplicate, upload, edit, preview, publish, rename and delete themes, with fonts, images, an isolated canvas scene, and colours and corners without code.
- Theme changes are security events, and the README explains how to write a theme.

### Fixed

- Many slow connections no longer use up the memory of Kauth.
- Wrong enrollment codes no longer block the right one.
- The Redis that the chart runs no longer logs `unexpected eof while reading` every five seconds.

## [0.4.0] - 2026-12-27

### Changed

- **Version 0.3.0 does not start on a database that this version has used.** Back it up before you upgrade.
- **Security events are deleted 365 days after they happened**, also the older ones at the first start.

### Added

- Rename and delete groups. A group that an application allows cannot be deleted. Events of a deleted group
  keep its last name.
- Edit the name and callback addresses of an application, and renew its client secret.
- Delete applications. Their events keep the last name.
- Reactivate disabled accounts. The management API returns the groups of an account.
- Filter security events by a person, a group or an application.
- Applications can sign a person out of Kauth (OpenID Connect RP-Initiated Logout), and return them to a
  registered sign-out address.

### Fixed

- The main button stays readable while it is pressed, and text fields keep a focus mark in forced colors.
- Screen readers hear how many security events a filter shows.

## [0.3.0] - 2026-12-27

### Added

- UserInfo endpoint at `/oidc/userinfo`, announced in discovery, for applications that require one. It
  returns only `sub`; the claims stay in the ID token. The access token is now a signed JWT for that
  endpoint.

## [0.2.0] - 2026-12-26

### Added

- Applications can send the client secret in the body of the token request (`client_secret_post`), as well
  as in the `Authorization` header.
- Administrators can give the administrator role to other active accounts, and remove it, from the console
  and the management API. The first administrator keeps the role and cannot be disabled, because recovery
  from the command line needs that account.
- Applications can ask for the `profile`, `email` and `groups` scopes. The ID token then has the username, the
  email, or the person's groups that are allowed on that application.
- Accounts can have an email, which only an administrator writes, from the console or the management API.
- Applications can ask for `offline_access` and renew the ID token with a refresh token. Kauth checks the
  session, the account and the groups on every renewal, and refused ones are security events.
- Guide to connect Grafana, Argo CD and Home Assistant.
- Every ID token has `sid`, a reference of the Kauth session, and the token response states the granted `scope`.

### Changed

- **Check before upgrading:** an application that already asks for `profile`, `email` or `groups` starts to receive
  them, so the role mappings it already has can start to apply. One that asks for `offline_access` receives a refresh
  token.
- A token request that repeats `scope` or `refresh_token` is refused with `invalid_request`.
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
