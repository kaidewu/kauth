# Kauth

A small, self-hosted identity provider for your own applications. People sign in once with a
passkey, and groups decide which applications each person can enter. It speaks OpenID Connect and
installs on any Kubernetes cluster with Helm.

![Sign-in page, dark theme](.github/images/sign-in.png)

![Console, light theme: an account and the applications it can enter](.github/images/console.png)

> Kauth is young, and nobody outside the project has audited its security.

## What it does

- **Passkeys only.** Every sign-in needs a passkey with user verification. There are no passwords and
  no fallback codes.
- **Accounts created by an administrator.** There is no public registration. A new user gets a
  one-time code, valid for ten minutes, to register a passkey. The first administrator gets one at
  installation.
- **Access by group.** A person enters an application only through a group it allows. Administrators
  get no exception.
- **Several administrators.** An administrator can give the role to other accounts and remove it. The
  first one always keeps it, because recovery from the command line needs that account.
- **OpenID Connect.** Authorization code flow with PKCE S256, signed ID tokens and renewal, for applications
  that have a backend, such as [Grafana, Argo CD and Home Assistant](#grafana-argo-cd-and-home-assistant).
- **A console** for accounts, groups, applications, sessions and security events, in light and dark.
- **A management API**, described at `/api/v1/openapi.json`.

It does not do social login, SAML, LDAP, user self-registration or a proxy for
applications that cannot speak OpenID Connect.

## Install

You need a Kubernetes cluster with an ingress controller and network policies, Helm, and a hostname
with a TLS certificate. Choose the hostname with care: passkeys are tied to it, and changing it later
invalidates all of them.

1. Create the namespace, the ingress certificate and the key that signs ID tokens. Keep a copy of
   that key somewhere safe.

   ```sh
   kubectl create namespace kauth
   kubectl -n kauth create secret tls kauth-tls --cert=fullchain.pem --key=privkey.pem
   openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 |
     kubectl -n kauth create secret generic kauth-signing-key --from-file=key=/dev/stdin
   ```

2. Write `values.yaml`. The two labels at the end must match the Pods of your ingress controller: this
   example is for ingress-nginx. Without `image.digest`, the chart runs the tag of its `appVersion`; set the digest, which each
   release build prints, to pin an exact image.

   ```yaml
   publicUrl: https://auth.example.com
   image:
     repository: ghcr.io/kaidewu/kauth
   ingress:
     className: nginx
     tls:
       secretName: kauth-tls
   networkPolicy:
     ingressControllerNamespace: ingress-nginx
     ingressControllerPodLabels:
       app.kubernetes.io/name: ingress-nginx
   ```

3. Install the chart from a clone of this repository.

   ```sh
   helm install kauth deploy/helm/kauth --namespace kauth --values values.yaml --wait
   ```

4. Read the one-time code of the first administrator:

   ```sh
   kubectl -n kauth get secret kauth-initial-admin -o jsonpath='{.data.code}' | base64 -d; echo
   ```

   Open `https://auth.example.com/enroll`, enter the username `admin` and the code, and register your
   passkey. Then sign in with it.

The code works once, within 24 hours of the last start of Kauth. To renew it, restart Kauth with
`kubectl -n kauth rollout restart deployment/kauth`. After you register the passkey, the code is useless.
`initialAdmin.username` sets another username, before the first start. Rename the account later in the
console.

If the last administrator loses every passkey, this command prints a new code, valid for ten minutes:

```sh
kubectl -n kauth exec deploy/kauth -c kauth -- /app/kauth recover-admin
```

Before you expose it to the internet, add a rate limit in front of `/api/v1/sign-in/`,
`/api/v1/enrollment/` and `/oidc/authorize`. Kauth has none of its own.
With a tunnel inside the cluster instead of an ingress controller, set `ingress.enabled: false` and put
the Pods of the tunnel in `networkPolicy`. Traffic from the ingress
controller to Kauth is plain HTTP inside the cluster.

## PostgreSQL and Redis

By default the chart runs both, reachable only by Kauth, over TLS and with generated passwords. To use
your own, name a Secret that holds its URL. You can replace one and keep the other.

| | Bundled (default) | Your own |
| --- | --- | --- |
| PostgreSQL | One Pod with a 1 GiB volume | `database.existingSecret` |
| Redis | One Pod, in memory only | `redis.existingSecret` |

```sh
kubectl -n kauth create secret generic my-postgres --from-file=url=postgres-url.txt
kubectl -n kauth create secret generic my-redis --from-file=url=redis-url.txt
```

```yaml
database:
  existingSecret: my-postgres   # postgres://user:password@host:5432/database
redis:
  existingSecret: my-redis      # rediss://user:password@host:6379/0
```

Both servers must offer TLS with a certificate valid for the host in the URL. When a private CA signs
it, put the CA certificate in a ConfigMap and name it in `dependencyTls.caConfigMap.name`.

About the bundled ones:

- **Nothing backs up the bundled PostgreSQL.** This writes a dump to your machine:
  `kubectl -n kauth exec kauth-postgres-0 -- pg_dump -U postgres -Fc kauth > kauth.dump`
- `helm uninstall` keeps the volume and the `kauth-postgres` Secret, so a new install finds its data.
  Delete both to start empty.
- The passwords are generated by Helm and read back from the cluster on each upgrade. Tools that render
  the chart without reading the cluster, such as Argo CD, would generate new ones every time. With
  those tools, use your own PostgreSQL and Redis.
- Changing from one to the other does not move any data.

All the settings are in [`values.yaml`](deploy/helm/kauth/values.yaml).

## Connect an application

1. In the console, register the application with its exact HTTPS callback address. The client secret is
   shown once.
2. Allow at least one group. Until then, nobody can enter.
3. In the application's backend, use any OpenID Connect library with these settings:

   | Setting | Value |
   | --- | --- |
   | Issuer | Your public URL, for example `https://auth.example.com` |
   | Flow | Authorization code with PKCE S256 |
   | Scope | `openid`, plus `profile`, `email`, `groups` and `offline_access` if needed |
   | Client authentication | `client_secret_basic` or `client_secret_post` |

   Each scope adds its own claims to the ID token:

   | Scope | Claims |
   | --- | --- |
   | `openid` | `sub` and the other sign-in claims, including `sid`, which names the Kauth session |
   | `profile` | `preferred_username` and `name`, both the username |
   | `email` | `email` and `email_verified: true` |
   | `groups` | `groups`: the person's groups that are allowed on this application, sorted |
   | `offline_access` | No claim. The response also has a refresh token, see step 5 |

   An administrator writes the email of each account, and it is optional. Without one, both email
   claims are absent. `email_verified: true` means that an administrator wrote the address, not that
   Kauth checked the mailbox.

   An application that already asks for `profile`, `email` or `groups` starts to receive these claims.
   Set the person's roles again from each ID token: if you asked for `groups` and the claim is
   missing, give no role or refuse the sign-in, and never keep the old role.

4. Identify people by `iss` and `sub` together, never by username or email: both can be released and
   go to another person. Kauth sends no messages.

   Do not link people or give roles by email either. An address can move to another person, and any
   administrator can write any address, on their own account too, so an application that links by
   email opens its profiles to them. In Grafana, leave `oauth_allow_insecure_email_lookup` off, its
   default.
5. The ID token expires after 300 seconds. Do not keep the application's session past that without
   asking Kauth again: Kauth cannot end a session that the application holds, so this is how removed
   access takes effect. There are two ways to ask:

   - send the browser to Kauth with `prompt=none`, or
   - with the `offline_access` scope, renew from the backend before the 300 seconds end, with
     `grant_type=refresh_token` and the same client authentication.

   `offline_access` is not offline access: the refresh token ends with the person's Kauth session, at
   sign-out, after one hour without use and at most twelve hours after the sign-in. An application
   that already asks for it starts to receive a refresh token.

   - The token does not change when you renew. Store it as a secret.
   - A renewal that answers `invalid_grant` means: end the application's session.
   - Renew only while the person is using the application, never on a timer. Each renewal keeps
     their Kauth session from going idle, including the console of an administrator. On a shared
     computer, sign out of Kauth before you leave.
   - If a refresh token may have leaked together with the client secret, revoke the session in the
     console: that is final. Removing the group or the assignment is not: the same token works again
     if access returns while the session is live.

## Grafana, Argo CD and Home Assistant

> These settings come from the source code and documentation of Grafana 12.3.0, Argo CD 3.3.0 and
> `hass-oidc-auth` 1.4.0. They have not been tested against running instances yet.

For each one, register it in the console with its callback, allow the groups that may enter, and put the
client ID and the secret in its settings. The examples use `https://auth.example.com` for Kauth. Its group
names are lowercase, so write them the same way in each application.

| | Grafana | Argo CD | Home Assistant |
| --- | --- | --- | --- |
| Needs | An email on each account | 3.3 or later | [`hass-oidc-auth`](https://github.com/christiaangoossens/hass-oidc-auth), a community integration |
| Shows the person as | Username | Email, or the `sub` identifier without one | Username |
| Applies a change of groups | At the next sign-in | At the next renewal | Never, after the first sign-in |
| Closes after losing access | Within 5 minutes | Within 5 minutes | It does not. Only new sign-ins stop |

### Grafana

Callback: `https://grafana.example.com/login/generic_oauth`. `root_url` must be the same address.

```ini
[server]
root_url = https://grafana.example.com

[auth.generic_oauth]
enabled = true
name = Kauth
client_id = <client ID>
client_secret = <client secret>
scopes = openid profile email groups offline_access
auth_url = https://auth.example.com/oidc/authorize
token_url = https://auth.example.com/oidc/token
use_pkce = true
use_refresh_token = true
login_attribute_path = preferred_username
role_attribute_path = contains(groups[*], 'grafana-admins') && 'Admin' || 'Viewer'
```

- Leave `api_url` empty: the claims are in the ID token, and UserInfo only returns `sub`.
- Without an email on the account, Grafana refuses the sign-in.
- A renewal that fails ends the Grafana session, also when Kauth is down at that moment.
- A dashboard that refreshes by itself keeps renewing, so while it is open the person's Kauth session does not
  go idle, up to its twelve hours. An administrator of Kauth should not leave one open.
- Someone who loses only `grafana-admins` keeps the role until they sign in again. Someone who loses every
  allowed group is out within five minutes.

### Argo CD

Callback: `https://argocd.example.com/auth/callback`. Put the client secret in the Secret `argocd-secret`,
under the key `oidc.kauth.clientSecret`.

```yaml
apiVersion: v1
kind: ConfigMap
metadata:
  name: argocd-cm
  namespace: argocd
  labels:
    app.kubernetes.io/part-of: argocd
data:
  url: https://argocd.example.com
  oidc.config: |
    name: Kauth
    issuer: https://auth.example.com
    clientID: <client ID>
    clientSecret: $oidc.kauth.clientSecret
    requestedScopes: ["openid", "profile", "email", "groups", "offline_access"]
    enablePKCEAuthentication: true
    refreshTokenThreshold: 4m
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: argocd-rbac-cm
  namespace: argocd
  labels:
    app.kubernetes.io/part-of: argocd
data:
  policy.default: role:readonly
  policy.csv: |
    g, argocd-admins, role:admin
```

- `refreshTokenThreshold` must be above zero and below five minutes. Its default is zero, which never renews.
- Argo CD renews only when it receives a request during the last minutes of the token, four with this
  setting. After five minutes without any, the person signs in again, without the passkey while their Kauth
  session lasts.
- Keep `scopes` in `argocd-rbac-cm` at its default, `[groups]`. With `email` there, whoever gets an address
  gets its role.
- The `argocd` command cannot sign in with Kauth: it needs a callback on `http://localhost`, and Kauth
  accepts only HTTPS. Use an Argo CD API token.

### Home Assistant

Home Assistant has no OpenID Connect of its own. Install the integration, then add this to
`configuration.yaml` and restart. Callback: `https://home.example.com/auth/oidc/callback`.

```yaml
auth_oidc:
  client_id: "<client ID>"
  client_secret: !secret kauth_client_secret
  discovery_url: "https://auth.example.com/.well-known/openid-configuration"
  display_name: "Kauth"
  roles:
    admin: "home-admins"
```

- The integration asks for `profile` and `groups` by itself.
- The role is set only when Home Assistant creates the person, at the first sign-in. Change it later in
  Home Assistant.
- Home Assistant keeps its own session and does not ask Kauth again. To put someone out, remove the group in
  Kauth and also the person in Home Assistant.
- Behind a proxy that does not send `X-Forwarded-Proto`, add `force_https: true` under `features`.
- Leave `automatic_user_linking` off, or turn it on only while you link the people you already have: it links
  by username, and a username can go to another person.

## Development

The server is Rust ([`src/`](src)) and the pages are TypeScript without a framework
([`web/`](web)). You need Rust, Node.js 22.23.1 or later, pnpm, Helm and
OpenSSL.

```sh
scripts/check.sh          # format, lint, tests, web build and chart
scripts/check.sh --full   # also the tests with PostgreSQL, Redis and Google Chrome, and the image
```

`--full` needs Docker and Google Chrome. It starts its own PostgreSQL and Redis and removes them at the
end. The GitHub workflow only builds the image and runs no tests, so run it before you tag a release.
[`examples/web-client`](examples/web-client) is a small application that signs in with Kauth.

Changes and release steps are in [`CHANGELOG.md`](CHANGELOG.md).

## Licence

[MIT](LICENCE). The libraries compiled into Kauth keep their own licences. The container image carries
their texts in `/app/licenses`. Five of them are under MPL-2.0: `crypto-glue`, `webauthn-rs`,
`webauthn-rs-core`, `webauthn-rs-proto` and `webauthn-attestation-ca`.
