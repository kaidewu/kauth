import { readFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { denial, errorCode, type Identity, KauthClient, type PendingSignIn } from "./kauth.ts";
import { type Expiring, ExpiringStore } from "./sessions.ts";

const LOGIN_COOKIE = "__Host-login";
const SESSION_COOKIE = "__Host-session";
const LOGIN_SECONDS = 600;
// `/login` is anonymous, so what it stores is bounded.
const MAX_PENDING_LOGINS = 1000;
const SIGN_IN = '<a href="/login">Sign in</a>';

function invalid(name: string): never {
  console.error(`missing or invalid setting: ${name}`);
  process.exit(1);
}

const setting = (name: string) => process.env[name] || invalid(name);

function httpsUrl(name: string): URL {
  const value = setting(name);
  const url = URL.canParse(value) ? new URL(value) : invalid(name);
  return url.protocol === "https:" ? url : invalid(name);
}

function readSettings() {
  const issuer = httpsUrl("KAUTH_ISSUER");
  const clientId = setting("CLIENT_ID");
  let secret = "";
  try {
    secret = readFileSync(setting("CLIENT_SECRET_FILE"), "utf8").trim();
  } catch {
    invalid("CLIENT_SECRET_FILE");
  }
  if (!secret) invalid("CLIENT_SECRET_FILE");
  const publicUrl = httpsUrl("PUBLIC_URL");
  if (publicUrl.href !== `${publicUrl.origin}/`) invalid("PUBLIC_URL");
  const port = Number(setting("PORT"));
  if (!Number.isInteger(port) || port < 1 || port > 65535) invalid("PORT");
  const callback = `${publicUrl.origin}/callback`;
  // `home` is also the sign-out address to register for this application.
  return { issuer, clientId, secret, callback, home: publicUrl.href, port };
}

const settings = readSettings();
const kauth = await KauthClient.discover(
  settings.issuer,
  settings.clientId,
  settings.secret,
  settings.callback,
).catch((error: unknown) => {
  console.error(`discovery failed: code=${errorCode(error)}`);
  process.exit(1);
});

const logins = new ExpiringStore<PendingSignIn & Expiring>(MAX_PENDING_LOGINS);
const sessions = new ExpiringStore<Identity>();

function cookie(request: IncomingMessage, name: string): string | undefined {
  const pair = request.headers.cookie
    ?.split(";")
    .map((part) => part.trim())
    .find((part) => part.startsWith(`${name}=`));
  return pair?.slice(name.length + 1);
}

function setCookie(name: string, value: string, maxAge?: number): string {
  const age = maxAge === undefined ? "" : `; Max-Age=${maxAge}`;
  return `${name}=${value}; Path=/; Secure; HttpOnly; SameSite=Lax${age}`;
}

const escapeHtml = (text: string) => text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

function send(
  response: ServerResponse,
  status: number,
  body: string,
  headers: Record<string, string | string[]> = {},
) {
  response.writeHead(status, {
    "content-type": "text/html; charset=utf-8",
    "cache-control": "no-store",
    "referrer-policy": "no-referrer",
    "x-content-type-options": "nosniff",
    "content-security-policy": "default-src 'none'",
    ...headers,
  });
  response.end(`<!doctype html><title>Kauth example client</title>${body}`);
}

async function signInAtKauth(response: ServerResponse, prompt?: "none", cookies: string[] = []) {
  const { pending, url } = await kauth.begin(prompt);
  const expiresAt = Math.floor(Date.now() / 1000) + LOGIN_SECONDS;
  const id = logins.insert({ ...pending, expiresAt });
  send(response, 303, "", {
    location: url.href,
    "set-cookie": [...cookies, setCookie(LOGIN_COOKIE, id, LOGIN_SECONDS)],
  });
}

async function callback(request: IncomingMessage, response: ServerResponse, query: string) {
  const failed = () => send(response, 400, `<p>Sign-in could not be completed.</p>${SIGN_IN}`);
  // Taken before anything else, so that a pending sign-in works once.
  const pending = logins.take(cookie(request, LOGIN_COOKIE));
  if (!pending) return failed();

  let identity: Identity;
  try {
    identity = await kauth.redeem(query, pending);
  } catch (error) {
    const denied = denial(error);
    console.error(`sign_in_failed code=${errorCode(error)}`);
    // Anything else may be forged, so it leaves an existing session alone.
    if (!denied) return failed();
    sessions.delete(cookie(request, SESSION_COOKIE));
    const [status, text] =
      denied === "access_denied"
        ? [403, "Kauth denied access."] as const
        : [401, "Sign in again."] as const;
    return send(response, status, `<p>${text}</p>${SIGN_IN}`, {
      "set-cookie": setCookie(SESSION_COOKIE, "", 0),
    });
  }

  sessions.delete(cookie(request, SESSION_COOKIE));
  send(response, 303, "", {
    location: "/account",
    "set-cookie": [
      setCookie(SESSION_COOKIE, sessions.insert(identity)),
      setCookie(LOGIN_COOKIE, "", 0),
    ],
  });
}

async function account(request: IncomingMessage, response: ServerResponse) {
  const id = cookie(request, SESSION_COOKIE);
  const session = sessions.get(id);
  if (!session) {
    if (id === undefined) {
      return send(response, 401, `<p>You are not signed in.</p>${SIGN_IN}`);
    }
    // Access ends before renewal starts. Clearing the cookie allows one automatic attempt only.
    sessions.delete(id);
    return signInAtKauth(response, "none", [setCookie(SESSION_COOKIE, "", 0)]);
  }
  send(
    response,
    200,
    `<h1>Account</h1><dl><dt>Issuer</dt><dd id="issuer">${escapeHtml(session.iss)}</dd>` +
      `<dt>Subject</dt><dd id="subject">${escapeHtml(session.sub)}</dd></dl>` +
      '<form method="post" action="/logout"><button>Sign out of this application</button></form>' +
      "<p>This does not sign you out of Kauth.</p>" +
      '<form method="post" action="/logout/kauth"><button>Sign out of Kauth too</button></form>',
  );
}

/** `everywhere` sends the browser on to Kauth, which closes its session and returns it. */
function logout(request: IncomingMessage, response: ServerResponse, everywhere: boolean) {
  // Not `Origin`: the pages send no referrer, so browsers send `Origin: null`.
  if (request.headers["sec-fetch-site"] !== "same-origin") {
    return send(response, 403, "<p>Request refused.</p>");
  }
  // Read before the session goes. Without one, Kauth asks the person.
  const idToken = sessions.get(cookie(request, SESSION_COOKIE))?.idToken;
  sessions.delete(cookie(request, SESSION_COOKIE));
  logins.delete(cookie(request, LOGIN_COOKIE));
  send(response, 303, "", {
    location: everywhere ? kauth.endSession(idToken, settings.home).href : "/",
    "set-cookie": [setCookie(SESSION_COOKIE, "", 0), setCookie(LOGIN_COOKIE, "", 0)],
  });
}

async function handle(request: IncomingMessage, response: ServerResponse) {
  // Only the path and the query are used; the `Host` header never is.
  const { pathname, search } = new URL(request.url ?? "/", "http://localhost");
  const route = request.method === "GET" ? pathname : "";
  if (route === "/") return send(response, 200, SIGN_IN);
  if (route === "/login") return signInAtKauth(response);
  if (route === "/callback") return callback(request, response, search);
  if (route === "/account") return account(request, response);
  if (request.method === "POST" && pathname === "/logout") return logout(request, response, false);
  if (request.method === "POST" && pathname === "/logout/kauth") {
    return logout(request, response, true);
  }
  send(response, 404, "<p>Not found.</p>");
}

createServer((request, response) => {
  handle(request, response).catch((error: unknown) => {
    console.error(`request_failed code=${errorCode(error)}`);
    if (!response.headersSent) send(response, 500, "<p>Something went wrong.</p>");
  });
}).listen(settings.port, "127.0.0.1", () => {
  console.log(`listening on 127.0.0.1:${settings.port}`);
});
