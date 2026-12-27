import assert from "node:assert/strict";
import { type ChildProcess, spawn } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, afterEach, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { type Answer, CLIENT_ID, CLIENT_SECRET, type FakeIssuer, startFakeIssuer, SUBJECT } from "./fake-issuer.ts";

const SERVER = fileURLToPath(new URL("../src/server.ts", import.meta.url));
const CLOCK = fileURLToPath(new URL("./clock.ts", import.meta.url));
const PUBLIC_URL = "https://client.test";

let dir: string;
let fake: FakeIssuer;
let client: ChildProcess;
let base: string;
/** Everything the browser received and everything the client wrote. */
let surface = "";

function freePort(): Promise<number> {
  const probe = createServer();
  return new Promise((resolve) => {
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address() as AddressInfo;
      probe.close(() => resolve(port));
    });
  });
}

function environment(port: number): NodeJS.ProcessEnv {
  return {
    PATH: process.env.PATH,
    NODE_EXTRA_CA_CERTS: fake.caFile,
    KAUTH_ISSUER: fake.issuer,
    CLIENT_ID,
    CLIENT_SECRET_FILE: join(dir, "secret"),
    PUBLIC_URL,
    PORT: String(port),
  };
}

before(async () => {
  dir = mkdtempSync(join(tmpdir(), "kauth-web-client-"));
  writeFileSync(join(dir, "secret"), `${CLIENT_SECRET}\n`);
  fake = await startFakeIssuer(dir);
  const port = await freePort();
  base = `http://127.0.0.1:${port}`;
  setClock();
  client = spawn(process.execPath, ["--import", CLOCK, SERVER], {
    env: { ...environment(port), CLOCK_FILE: join(dir, "clock") },
  });
  await new Promise<void>((resolve, reject) => {
    const read = (chunk: Buffer) => {
      surface += chunk;
      if (surface.includes("listening on")) resolve();
    };
    client.stdout?.on("data", read);
    client.stderr?.on("data", read);
    client.once("exit", () => reject(new Error("the client did not start")));
  });
});

after(async () => {
  client?.kill();
  await fake?.close();
  rmSync(dir, { recursive: true, force: true });
});

/** Moves the client and the fake issuer to `ms`; without it, back to the real clock. */
function setClock(ms?: number) {
  writeFileSync(join(dir, "clock"), ms === undefined ? "" : String(ms));
  if (fake) fake.now = ms;
}

afterEach(() => setClock());

async function get(
  path: string,
  cookies: string[] = [],
  method = "GET",
  headers: Record<string, string> = {},
) {
  const response = await fetch(base + path, {
    method,
    redirect: "manual",
    headers: { ...headers, cookie: cookies.join("; ") },
  });
  const body = await response.text();
  surface += JSON.stringify([...response.headers]) + body;
  return { status: response.status, body, headers: response.headers };
}

const setCookies = (headers: Headers) => headers.getSetCookie();
const pair = (headers: Headers, name: string) =>
  setCookies(headers)
    .find((value) => value.startsWith(`${name}=`))
    ?.split(";")[0];

/** Reads a redirect to Kauth and makes the fake issuer expect it. */
function expectSignIn(response: Awaited<ReturnType<typeof get>>) {
  assert.equal(response.status, 303);
  const query = new URL(response.headers.get("location") ?? "").searchParams;
  fake.expected = {
    nonce: query.get("nonce") ?? "",
    challenge: query.get("code_challenge") ?? "",
  };
  const login = pair(response.headers, "__Host-login") ?? "";
  return { response, query, login, state: query.get("state") ?? "" };
}

/** Starts a sign-in that the user asked for. */
const begin = async (cookies: string[] = []) => expectSignIn(await get("/login", cookies));

/** The session is refused, its cookie cleared, and one silent sign-in starts. */
async function assertEnded(session: string) {
  const response = await get("/account", [session]);
  const started = expectSignIn(response);
  const location = response.headers.get("location") ?? "";
  assert.ok(location.startsWith(`${fake.issuer}/oidc/authorize?`));
  assert.equal(started.query.get("prompt"), "none");
  assert.match(setCookies(response.headers)[0] ?? "", /^__Host-session=; .*Max-Age=0$/);
  assert.ok(!response.body.includes(SUBJECT));
  return started;
}

/** Answers a started sign-in, with only the cookie a browser would still hold. */
async function finish(
  started: ReturnType<typeof expectSignIn>,
  answer: Answer = {},
  parameters: Record<string, string | undefined> = {},
) {
  fake.answer = answer;
  const path = callbackPath({ code: "code", state: started.state, iss: fake.issuer, ...parameters });
  const response = await get(path, [started.login]);
  return { response, session: pair(response.headers, "__Host-session") };
}

const callbackPath = (parameters: Record<string, string | undefined>) =>
  `/callback?${new URLSearchParams(JSON.parse(JSON.stringify(parameters)))}`;

/** A whole sign-in in which only what is passed differs from a good one. */
async function signIn(
  answer: Answer = {},
  parameters: Record<string, string | undefined> = {},
  cookies: string[] = [],
) {
  fake.answer = answer;
  const started = await begin(cookies);
  const path = callbackPath({ code: "code", state: started.state, iss: fake.issuer, ...parameters });
  const response = await get(path, [started.login, ...cookies]);
  return { ...started, path, response, session: pair(response.headers, "__Host-session") };
}

async function assertSignedIn(cookies: string[] = []) {
  const result = await signIn({}, {}, cookies);
  assert.equal(result.response.status, 303);
  assert.equal(result.response.headers.get("location"), "/account");
  const session = result.session ?? "";
  const account = await get("/account", [session]);
  assert.equal(account.status, 200);
  assert.ok(account.body.includes(SUBJECT) && account.body.includes(fake.issuer));
  return { ...result, session };
}

function assertRefused(result: { response: { status: number; body: string }; session?: string }) {
  assert.equal(result.response.status, 400);
  assert.ok(result.response.body.includes("Sign-in could not be completed."));
  assert.equal(result.session, undefined);
}

test("a good sign-in gives a session with safe cookies and pages", async () => {
  const first = await assertSignedIn();
  assert.equal(first.query.get("redirect_uri"), `${PUBLIC_URL}/callback`);
  assert.equal(first.query.get("scope"), "openid");
  assert.equal(first.query.get("code_challenge_method"), "S256");

  const attributes = "; Path=/; Secure; HttpOnly; SameSite=Lax";
  assert.deepEqual(setCookies(first.response.headers), [
    `${first.session}${attributes}`,
    `__Host-login=${attributes}; Max-Age=0`,
  ]);
  assert.deepEqual(setCookies((await begin()).response.headers).map((c) => c.replace(/=[^;]+/, "=")), [
    `__Host-login=${attributes}; Max-Age=600`,
  ]);
  assert.notEqual(first.session.split("=")[1], first.login.split("=")[1]);

  const second = await assertSignedIn([first.session]);
  assert.notEqual(second.session, first.session);
  await assertEnded(first.session);
  assert.equal(first.query.get("prompt"), null);

  const { headers } = await get("/");
  assert.equal(headers.get("cache-control"), "no-store");
  assert.equal(headers.get("referrer-policy"), "no-referrer");
  assert.equal(headers.get("x-content-type-options"), "nosniff");
  assert.equal(headers.get("content-security-policy"), "default-src 'none'");
});

const badTokens: Record<string, Answer> = {
  "a wrong nonce": { claims: () => ({ nonce: "another" }) },
  "a missing nonce": { claims: () => ({ nonce: undefined }) },
  "a bad signature": { wrongKey: true },
  "a wrong issuer": { claims: () => ({ iss: "https://other.test" }) },
  "a wrong audience": { claims: () => ({ aud: "another-client" }) },
  "an expiry 10 seconds ago": { claims: (now) => ({ iat: now - 310, exp: now - 10 }) },
  "no ID token": { noIdToken: true },
};

for (const [name, answer] of Object.entries(badTokens)) {
  test(`a token answer with ${name} creates no session`, async () => {
    const before = fake.tokenRequests;
    assertRefused(await signIn(answer));
    assert.equal(fake.tokenRequests, before + 1);
  });
}

const badCallbacks: Record<string, Record<string, string | undefined>> = {
  "a wrong state": { state: "another" },
  "no state": { state: undefined },
  "a wrong issuer": { iss: "https://other.test" },
  "no issuer": { iss: undefined },
};

for (const [name, parameters] of Object.entries(badCallbacks)) {
  test(`a callback with ${name} creates no session`, async () => {
    const before = fake.tokenRequests;
    assertRefused(await signIn({}, parameters));
    assert.equal(fake.tokenRequests, before);
  });
}

test("a callback works once, and not without a pending sign-in", async () => {
  const first = await signIn();
  assert.equal(first.response.status, 303);
  const before = fake.tokenRequests;
  for (const cookies of [[first.login], []]) {
    const response = await get(first.path, cookies);
    assertRefused({ response, session: pair(response.headers, "__Host-session") });
  }
  assert.equal(fake.tokenRequests, before);
});

const denials = [
  { error: "access_denied", status: 403, text: "Kauth denied access." },
  { error: "login_required", status: 401, text: "Sign in again." },
];

for (const { error, status, text } of denials) {
  test(`${error} ends the session only with the right state`, async () => {
    const { session } = await assertSignedIn();
    const denied = { code: undefined, error };

    assertRefused(await signIn({}, { ...denied, state: "forged" }, [session]));
    assert.equal((await get("/account", [session])).status, 200);

    const { response } = await signIn({}, denied, [session]);
    assert.equal(response.status, status);
    assert.ok(response.body.includes(text) && response.body.includes('href="/login"'));
    assert.match(setCookies(response.headers).join(), /^__Host-session=; .*Max-Age=0$/);
    await assertEnded(session);
  });
}

test("another failed sign-in leaves the session alone", async () => {
  const { session } = await assertSignedIn();
  assertRefused(await signIn({ wrongKey: true }, {}, [session]));
  assert.equal((await get("/account", [session])).status, 200);
});

/** A session at a frozen clock whose deadline, `end` in milliseconds, is 200 seconds away. */
async function shortSession() {
  const now = Math.floor(Date.now() / 1000);
  setClock(now * 1000);
  const { session = "" } = await signIn({ claims: () => ({ exp: now + 200 }) });
  return { session, end: (now + 200) * 1000 };
}

test("the session ends exactly at the expiry of the ID token, whatever the activity", async () => {
  const { session, end } = await shortSession();
  setClock(end - 1);
  for (let i = 0; i < 20; i++) assert.equal((await get("/account", [session])).status, 200);
  setClock(end);
  await assertEnded(session);
});

test("renewal gives a new session that ends at the new expiry", async () => {
  const { session, end } = await shortSession();
  setClock(end);
  const renewed = await finish(await assertEnded(session));
  assert.equal(renewed.response.status, 303);
  assert.equal(renewed.response.headers.get("location"), "/account");
  const next = renewed.session ?? "";
  assert.notEqual(next, session);
  setClock(end + 300_000 - 1);
  assert.equal((await get("/account", [next])).status, 200);
  setClock(end + 300_000);
  await assertEnded(next);
});

test("an ended session stays ended when the clock steps back", async () => {
  const { session, end } = await shortSession();
  setClock(end);
  await assertEnded(session);
  setClock(end - 1000);
  await assertEnded(session);
});

const failedRenewals: [string, Answer, Record<string, string | undefined>, number][] = [
  ["access_denied", {}, { code: undefined, error: "access_denied" }, 403],
  ["login_required", {}, { code: undefined, error: "login_required" }, 401],
  ["a token endpoint error", { tokenError: true }, {}, 400],
  ["a bad signature", { wrongKey: true }, {}, 400],
];

for (const [name, answer, parameters, status] of failedRenewals) {
  test(`a renewal with ${name} ends in a page, not a redirect`, async () => {
    const { session, end } = await shortSession();
    setClock(end);
    const { response, session: cookie } = await finish(
      await assertEnded(session),
      answer,
      parameters,
    );
    assert.equal(response.status, status);
    assert.equal(response.headers.get("location"), null);
    assert.ok(response.body.includes('href="/login"'));
    assert.ok(cookie === undefined || cookie === "__Host-session=");
    const account = await get("/account");
    assert.equal(account.status, 401);
    assert.equal(account.headers.get("location"), null);
  });
}

test("a renewal that returns another subject replaces the identity", async () => {
  const other = "1a7e3c52-0f4b-4d86-9c31-8b5a2e6d4f90";
  const { session, end } = await shortSession();
  setClock(end);
  const renewed = await finish(await assertEnded(session), { claims: () => ({ sub: other }) });
  const account = await get("/account", [renewed.session ?? ""]);
  assert.ok(account.body.includes(other) && !account.body.includes(SUBJECT));
});

test("local sign-out needs a same-origin POST and ends only what it names", async () => {
  const { session } = await assertSignedIn();
  const started = await begin([session]);
  const cookies = [session, started.login];
  for (const site of ["cross-site", "same-site", undefined]) {
    const headers: Record<string, string> = site ? { "sec-fetch-site": site } : {};
    const refused = await get("/logout", cookies, "POST", headers);
    assert.equal(refused.status, 403);
    assert.deepEqual(setCookies(refused.headers), []);
    assert.equal((await get("/account", [session])).status, 200);
  }
  const sameOrigin = { "sec-fetch-site": "same-origin" };
  assert.equal((await get("/logout", cookies, "GET", sameOrigin)).status, 404);

  const done = await get("/logout", cookies, "POST", sameOrigin);
  assert.equal(done.status, 303);
  assert.equal(done.headers.get("location"), "/");
  assert.deepEqual(
    setCookies(done.headers).map((c) => [c.split(";")[0], c.endsWith("Max-Age=0")]),
    [
      ["__Host-session=", true],
      ["__Host-login=", true],
    ],
  );
  const before = fake.tokenRequests;
  assertRefused(await finish(started));
  assert.equal(fake.tokenRequests, before);
  await assertEnded(session);
});

/** Not through `get`: the redirect carries the ID token, which the last test looks for. */
async function signOutOfKauth(cookies: string[], site = "same-origin") {
  const response = await fetch(`${base}/logout/kauth`, {
    method: "POST",
    redirect: "manual",
    headers: { "sec-fetch-site": site, cookie: cookies.join("; ") },
  });
  await response.text();
  const location = response.headers.get("location");
  return {
    status: response.status,
    target: location === null ? undefined : new URL(location),
    cleared: setCookies(response.headers).map((c) => [c.split(";")[0], c.endsWith("Max-Age=0")]),
  };
}

test("sign-out of Kauth ends the local session and sends its ID token to Kauth", async () => {
  const { session } = await assertSignedIn();
  const idToken = fake.secrets.at(-1);
  const refused = await signOutOfKauth([session], "cross-site");
  assert.deepEqual([refused.status, refused.target, refused.cleared], [403, undefined, []]);
  assert.equal((await get("/account", [session])).status, 200);

  const done = await signOutOfKauth([session]);
  assert.equal(done.status, 303);
  assert.equal(done.target?.origin + (done.target?.pathname ?? ""), `${fake.issuer}/oidc/logout`);
  // Booleans, so that a failure prints no token.
  assert.ok(done.target?.searchParams.get("id_token_hint") === idToken);
  assert.equal(done.target?.searchParams.get("client_id"), CLIENT_ID);
  assert.equal(done.target?.searchParams.get("post_logout_redirect_uri"), `${PUBLIC_URL}/`);
  assert.deepEqual(done.cleared, [
    ["__Host-session=", true],
    ["__Host-login=", true],
  ]);
  await assertEnded(session);

  const without = await signOutOfKauth([session]);
  assert.deepEqual(
    [...(without.target?.searchParams.keys() ?? [])].sort(),
    ["client_id", "post_logout_redirect_uri"],
  );
});

test("too many pending sign-ins drop the oldest", async () => {
  const oldest = await begin();
  for (let i = 0; i < 1000; i++) await get("/login");
  const path = callbackPath({ code: "code", state: oldest.state, iss: fake.issuer });
  const response = await get(path, [oldest.login]);
  assertRefused({ response });
  await assertSignedIn();
});

test("a missing or invalid setting stops the client and is named", async () => {
  const good = environment(await freePort());
  const cases = [
    ...["KAUTH_ISSUER", "CLIENT_ID", "CLIENT_SECRET_FILE", "PUBLIC_URL", "PORT"].map(
      (name) => [name, undefined] as const,
    ),
    ["PUBLIC_URL", "http://client.test"] as const,
    ["PUBLIC_URL", "https://client.test/app"] as const,
  ];
  for (const [name, value] of cases) {
    const child = spawn(process.execPath, [SERVER], { env: { ...good, [name]: value } });
    let output = "";
    child.stderr.on("data", (chunk) => (output += chunk));
    const code = await new Promise((resolve) => child.once("close", resolve));
    assert.equal(code, 1);
    assert.equal(output, `missing or invalid setting: ${name}\n`);
  }
});

test("a good sign-in still works, and nothing secret reached the browser or the log", async () => {
  await assertSignedIn();
  assert.ok(fake.secrets.length > 0);
  assert.ok([CLIENT_SECRET, ...fake.secrets].every((secret) => !surface.includes(secret)));
});
