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
- **OpenID Connect.** Authorization code flow with PKCE S256 and signed ID tokens, for applications
  that have a backend.
- **A console** for accounts, groups, applications, sessions and security events, in light and dark.
- **A management API**, described at `/api/v1/openapi.json`.

It does not do social login, SAML, LDAP, user self-registration, a UserInfo endpoint, refresh tokens
or a proxy for applications that cannot speak OpenID Connect.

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
   | Scope | `openid` |
   | Client authentication | `client_secret_basic` |

4. Identify people by `iss` and `sub` together. Kauth sends no username or email.
5. End the application's session when the ID token expires, after 300 seconds, and ask Kauth again with
   `prompt=none`. That is how removed access takes effect: Kauth cannot end a session that the
   application holds.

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
