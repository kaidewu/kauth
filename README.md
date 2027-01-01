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
  installation. Accounts are disabled, not deleted. A reactivated account returns with its passkeys, groups,
  email and role, or as pending if it has no passkey. Its old sessions stay ended. After a lost device,
  reactivate it and then use Recover.
- **Access by group.** A person enters an application only through a group it allows. Administrators
  get no exception. A group can be deleted only when no application allows it. That removes its
  memberships, not the accounts, and cannot be undone.
- **Several administrators.** An administrator can give the role to other accounts and remove it. The
  first one always keeps it, because recovery from the command line needs that account.
- **OpenID Connect.** Authorization code flow with PKCE S256, signed ID tokens and renewal, for applications
  that have a backend, such as [Grafana, Argo CD and Home Assistant](#grafana-argo-cd-and-home-assistant).
- **A console** for accounts, groups, applications, sessions and security events, in light and dark.
  Security events are deleted one year (365 days) after they happen. There is no setting for this.
- **A management API**, described at `/api/v1/openapi.json`.
- **[Login themes](#login-themes)** for the sign-in and access denied pages that applications show.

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

1. In the console, register the application with its exact HTTPS callback address and, if it will
   [sign out of Kauth](#sign-out), its sign-out addresses. The client secret is shown once.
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

### Sign out

An application that ends its own session leaves the Kauth session open, so the next sign-in asks for no
passkey. To close it too, the application sends the browser to the `end_session_endpoint` of the
discovery document (OpenID Connect RP-Initiated Logout 1.0), by `GET` or `POST`.

- Register its sign-out addresses in the console: up to ten, HTTPS. `post_logout_redirect_uri` must equal
  one of them exactly. The bare address of a site can be registered with or without the final slash, and is
  compared as registered.
- With an `id_token_hint` of the browser's current Kauth session, even an expired one, Kauth signs out at
  once. Otherwise it asks the person first.
- Kauth returns the person, with the `state` it received, only to a registered address of the application
  that `id_token_hint` or `client_id` names. It shows its own page instead when the two disagree, or when the
  `id_token_hint` is not one Kauth signed, even if `client_id` is right. Signing out still happens.
- Prefer `POST`. A `GET` leaves the ID token, which may hold an email, in the logs of your Ingress.
- Other applications that renew with Kauth end within five minutes. Those with their own session, such as
  Home Assistant, stay open: Kauth does not tell them.

### Change, renew and delete

- Renaming a group changes the name that applications receive in `groups`, from the next ID token. If an
  application gives a role by the old name, change it there too.
- An application's name, callback addresses and sign-out addresses can be edited. The client ID stays.
  Removing a callback stops new sign-ins through it, and one in progress can still finish for up to 60
  seconds.
- Deleting an application cannot be undone. It removes its allowed groups, codes and refresh tokens. Its
  own sessions last until it ends them, and tokens already issued for up to five minutes.
- To renew a client secret, open the application in the console. The old secret stops working at once, so
  the application fails until it has the new one, which is shown once. Refresh tokens already issued keep
  working with the new secret.

If a client secret leaks:

1. Remove any callback or sign-out address that you do not recognise.
2. Renew the secret and put the new one in the application.
3. If refresh tokens may have leaked too, revoke the sessions of the affected people in the console,
   because those tokens work with the new secret. Revoking is final. Removing a group is not: the same
   token works again if access returns while the session is live.

## Grafana, Argo CD and Home Assistant

> These settings come from the source code and documentation of Grafana 12.3.0, Argo CD 3.3.0 and
> `hass-oidc-auth` 1.4.0. They have not been tested against running instances yet.

For each one, register it in the console with its callback and, where given, its sign-out address, allow the
groups that may enter, and put the client ID and the secret in its settings. The examples use `https://auth.example.com` for Kauth. Its group
names are lowercase, so write them the same way in each application.

| | Grafana | Argo CD | Home Assistant |
| --- | --- | --- | --- |
| Needs | An email on each account | 3.3 or later | [`hass-oidc-auth`](https://github.com/christiaangoossens/hass-oidc-auth), a community integration |
| Shows the person as | Username | Email, or the `sub` identifier without one | Username |
| Applies a change of groups | At the next sign-in | At the next renewal | Never, after the first sign-in |
| Closes after losing access | Within 5 minutes | Within 5 minutes | It does not. Only new sign-ins stop |
| Its sign-out closes Kauth too | With the setting below | With the setting below | No |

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
signout_redirect_url = https://auth.example.com/oidc/logout?client_id=<client ID>&post_logout_redirect_uri=https%3A%2F%2Fgrafana.example.com%2Flogin
```

Sign-out address: `https://grafana.example.com/login`.

- Grafana adds `id_token_hint` while its token is still valid. Without it, Kauth asks before it signs out.
  It sends the request by `GET`, so the ID token reaches your Ingress logs.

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
    logoutURL: https://auth.example.com/oidc/logout?id_token_hint={{token}}&post_logout_redirect_uri={{logoutRedirectURL}}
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

- Sign-out address: `https://argocd.example.com`, without a final slash. Argo CD sends the request by
  `GET`, so the ID token reaches your Ingress logs. If its token has already expired when you sign out, it
  does not go to Kauth, and the Kauth session stays open.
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
- Signing out of Home Assistant cannot sign out of Kauth: the integration has no setting for it. On a shared
  computer, also open `https://auth.example.com/oidc/logout`, where Kauth asks and then signs you out.
- Behind a proxy that does not send `X-Forwarded-Proto`, add `force_https: true` under `features`.
- Leave `automatic_user_linking` off, or turn it on only while you link the people you already have: it links
  by username, and a username can go to another person.

## Login themes

A theme changes how two pages look: **sign in** and **access denied**, when an application sends a
person to Kauth. Every other page never has a theme: the console, opening Kauth directly, passkeys,
enrollment, invalid request and sign-out.

Each application uses its own theme or the default. Five are built in: `nostromo` (today's page, and
the first default), `graphite`, `poster`, `orchard` and `ridge`. Built-in themes cannot be edited:
duplicate one to change it.

### Make one

In the console, open **Themes** and use **Duplicate** or **Upload theme**. An upload takes the files
one by one, without ZIP, and creates a draft. Edit it, preview it and **Publish**. Only a built-in or
published theme can be assigned. A draft never reaches an application. Publishing a theme in use
changes it on the next load, and there is no history to go back to.

The preview has no passkey and its links do nothing. If you leave the page before the preview has
settled, for example because a theme froze it, it stays off until you choose **Show preview**.

**The files of a theme are public, drafts included.** Kauth serves them without a session to anyone
who has their address, and the layout is part of the page. Never put a secret or private data in any
of them. Photos keep their metadata, such as the place where they were taken.

### Files and limits

| File | What it is |
| --- | --- |
| `login.html` | The layout. Required to publish |
| `theme.css` | Styles |
| `scene.js` | An animated background. Saving it empty removes it |
| `theme.json` | A few colours and the corner radius, without writing CSS |
| `.woff2` | Fonts |
| `.png`, `.jpg`, `.jpeg`, `.webp`, `.svg` | Images |

| Limit | Value |
| --- | --- |
| One file | 1 MiB |
| One theme | 20 files and 3 MiB |
| Own themes | 20 |
| Theme name | 3 to 64 letters, digits, `.`, `_` or `-`, starting with a letter or digit. Stored in lower case |
| File name | Up to 64 of the same characters, starting with a letter or digit, extension in lower case. No folders |

The content of a file must match its extension. Code files and SVG are UTF-8 without control
characters other than tab and line breaks. An SVG starts with an `<svg>` root that has
`xmlns="http://www.w3.org/2000/svg"`. Only fonts and images can be removed from a theme.

`theme.json` takes only these keys, without `null` or arrays. All of them are optional:

| Key | Value |
| --- | --- |
| `name` | A theme name, proposed in the upload dialog |
| `tokens.bg`, `.ink`, `.accent`, `.accent-ink`, `.field` | `light`, `dark` or both, each `#` and six hexadecimal digits |
| `tokens.radius` | A whole number of pixels, 0 to 24 |

A value in `theme.json` wins over `theme.css`.

### The layout and `{{sign-in}}`

`login.html` is a piece of HTML, without `<!doctype>`, `<html>`, `<head>` or `<body>`. Write
`{{sign-in}}` exactly once: Kauth puts its own block there, with the heading, the form and the
messages. A theme cannot change those texts.

The mark goes at the top level or inside `div`, `main`, `section`, `article`, `aside`, `header`,
`footer`, `nav`, `figure` or `figcaption`, and nothing around it may have `aria-hidden` or `role`.

| Allowed elements | Where |
| --- | --- |
| `div`, `main`, `section`, `article`, `aside`, `header`, `footer`, `nav`, `figure`, `figcaption` | Containers |
| `ul`, `ol`, `li` | `li` only inside a list, and a list holds only `li` |
| `p`, `h1` to `h6`, `hr` | These hold only the inline elements below |
| `span`, `strong`, `em`, `b`, `i`, `small`, `br`, `img`, `svg` | Inline |
| `g`, `path`, `circle`, `ellipse`, `rect`, `line`, `polyline`, `polygon`, `text`, `tspan`, `defs`, `clipPath`, `mask`, `linearGradient`, `radialGradient`, `stop` | Inside `svg` |

| Allowed attributes | On |
| --- | --- |
| `class`, `id`, `lang`, `dir`, `aria-hidden`, `aria-label`, `aria-labelledby`, `aria-describedby` | Any element |
| `role` with `img`, `presentation` or `none` | Any element |
| `src`, `alt`, `width`, `height` | `img`. `src` is the bare name of an image of the theme |
| `x`, `y`, `x1`, `y1`, `x2`, `y2`, `cx`, `cy`, `r`, `rx`, `ry`, `fx`, `fy`, `fr`, `d`, `points`, `width`, `height`, `dx`, `dy`, `viewBox`, `preserveAspectRatio`, `transform`, `xmlns` (the SVG one) | `svg` and inside it |
| `fill`, `fill-opacity`, `fill-rule`, `stroke`, `stroke-width`, `stroke-linecap`, `stroke-linejoin`, `stroke-miterlimit`, `stroke-dasharray`, `stroke-dashoffset`, `stroke-opacity`, `opacity`, `clip-path`, `clip-rule`, `mask`, `stop-color`, `stop-opacity`, `offset`, `gradientUnits`, `gradientTransform`, `spreadMethod`, `clipPathUnits`, `maskUnits`, `maskContentUnits` | `svg` and inside it |
| `text-anchor`, `dominant-baseline`, `font-family`, `font-size`, `font-weight`, `font-style`, `letter-spacing`, `textLength`, `lengthAdjust`, `rotate` | `svg` and inside it |

A `url()` in an SVG attribute can only name an `id` of the layout, as in `fill="url(#sky)"`.

Close every element that has an end tag; `<div/>` is refused outside `svg`. An `id` starts with a
letter, has up to 64 letters, digits, `_` or `-`, is unique, and is none of `scheme`, `sign-in`,
`fields`, `username`, `session`, `signed-in-user`, `console-link`, `no-console`, `sign-out`, `status`,
`return-line`, `return` or `scene`.

### What `theme.css` can style

The page is `<body class="root">`, then `<div class="page">`, which holds the light and dark button,
your layout and, at the mark, Kauth's block. Your styles win over Kauth's.

| Element | What it is |
| --- | --- |
| `.root` | The body |
| `.page[data-page="sign-in"]`, `.page[data-page="denied"]` | The whole page |
| `.page main` | A centred column, if your layout has a `main` |
| `#scheme` | The light and dark button |
| `#scene` | The frame of the scene, behind everything |
| `h1`, `p`, `a` | In the block of both pages |
| `#sign-in`, `#fields`, `label`, `#username`, `button.primary` | Sign in: the form |
| `#status` | Sign in: the message under the form |
| `#session`, `#signed-in-user`, `#console-link`, `#no-console`, `#sign-out` | Sign in: a person already signed in. Rarely seen with a theme |
| `#return-line`, `#return` | Access denied: the link back to the application |

| State, on `.page` | When |
| --- | --- |
| `[data-state="form"]` | Ready to sign in |
| `[data-state="working"]` | Waiting for the passkey, or signing in |
| `[data-state="cancelled"]` | The person cancelled the passkey |
| `[data-state="failed"]` | Any other message |
| `[data-state="denied"]` | The access denied page |

The form is also disabled while it waits: `#fields:disabled`.

| Variable | Used for |
| --- | --- |
| `--bg`, `--ink` | Background and text |
| `--muted` | Status and disabled text |
| `--line` | Borders of inputs and secondary buttons |
| `--field` | Background of the input |
| `--accent`, `--accent-ink` | Button, focus outline, and text on the button |
| `--radius` | Corners. `6px` by default |
| `--font`, `--font-head`, `--head-weight` | Text font, heading font and heading weight |
| `--scheme-ink` | Colour of the light and dark button. `--ink` if not set |

Set them on `.page`. For both schemes, write `light-dark(<light>, <dark>)`. Load a font or an image
by its bare name, as in `url("brand.woff2")`. A few rules cannot be overridden: what is `hidden`
stays hidden, and the scene stays behind the page and takes no clicks. Everything else can be, even
hiding the form, so preview before you publish.

### The scene

`scene.js` runs in a worker, in a sandboxed frame behind the page. It draws on a 2D canvas that it
gets in its first message. Set `onmessage`: each message has the current values, and one comes again
when the size, the state, the scheme or the motion preference changes.

| Field of `data` | Value |
| --- | --- |
| `canvas` | An `OffscreenCanvas`, in the first message only |
| `width`, `height`, `scale` | Size of the window in CSS pixels, and the device pixel ratio |
| `state` | `form`, `working`, `cancelled`, `failed` or `denied` |
| `reducedMotion` | `true` if the person asked for less motion. Honour it |
| `tokens` | The colours `bg`, `ink`, `muted`, `line`, `field`, `accent` and `accent-ink` as computed |

It cannot read the page, the form or the session, use the network, or load HTML, SVG, images or
fonts. It has no WebGL, `eval`, `Worker` or `postMessage`. Only the first 100 console calls are
printed, and its errors are not shown. If it makes the page slow, the page removes it and does not
start that version again in that tab.

### Publishing

These prevent publishing. The console shows up to 50, each with its file and line:

| Fault | Meaning |
| --- | --- |
| `mark_missing`, `mark_repeated`, `mark_misplaced` | `{{sign-in}}` is not there exactly once, in an allowed place |
| `element`, `attribute`, `identifier` | Something in `login.html` that is not allowed |
| `malformed` | In `login.html`, a doctype or broken or unclosed HTML. In `theme.css`, an unclosed comment, string or `url(`, or another function inside `url()` or `image()`. In an SVG, a tag or comment that does not end |
| `too_deep`, `too_many_images` | More than 64 levels of elements, or more than 200 `img` |
| `other_site` | An address of another site, in `login.html`, `theme.css`, `scene.js` or an SVG. Comments count only in `scene.js` |
| `data_address` | A `data:` address in `login.html` or `theme.css` |
| `import` | `@import` in CSS |
| `missing_file` | A file that the theme does not have, or cannot serve |

Kauth does not check that CSS or `scene.js` is otherwise correct: a missing `}` or a script error
still publishes, so look at the preview.

Publishing is also refused if someone else changed the theme since you opened it. Some mistakes are
refused earlier, at upload: a wrong name, type, content or `theme.json`, and a passed limit.

Only one thing warns without preventing publishing: low contrast, under 4.5, between the button
colour (`accent`) and its text (`accent-ink`).

### A minimal theme

Save these four files and upload them together. `login.html`:

```html
<main>
  {{sign-in}}
</main>
```

`theme.css`:

```css
.page {
  --head-weight: 700;
}

.page[data-state="failed"] h1 {
  color: var(--accent);
}
```

`theme.json`:

```json
{
  "name": "plain",
  "tokens": {
    "accent": { "light": "#1d4ed8", "dark": "#93c5fd" },
    "accent-ink": { "light": "#ffffff", "dark": "#0b1220" },
    "radius": 12
  }
}
```

`scene.js`:

```js
let canvas;

onmessage = ({ data }) => {
  canvas ??= data.canvas;
  canvas.width = data.width * data.scale;
  canvas.height = data.height * data.scale;
  const context = canvas.getContext("2d");
  context.fillStyle = data.tokens.accent;
  context.fillRect(0, 0, canvas.width, 8 * data.scale);
};
```

### When a theme goes wrong

Open Kauth at its own address and sign in: that page never has a theme. In **Themes**, under **Where
each theme is used**, give the application `nostromo` and press **Save**. If it shows **Same as
default**, you can change the **Default** row instead. The change applies on the next load. A theme cannot be deleted while an application or the default uses it.

If Kauth cannot read a theme, it shows today's page.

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
[`examples/web-client`](examples/web-client) is a small application that signs in with Kauth. Its
sign-out address is its `PUBLIC_URL` with the final slash.

Changes and release steps are in [`CHANGELOG.md`](CHANGELOG.md).

## Licence

[MIT](LICENCE). The libraries compiled into Kauth keep their own licences. The container image carries
their texts in `/app/licenses`. Five of them are under MPL-2.0: `crypto-glue`, `webauthn-rs`,
`webauthn-rs-core`, `webauthn-rs-proto` and `webauthn-attestation-ca`.
