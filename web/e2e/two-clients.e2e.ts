import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Page } from "@playwright/test";
import { env, launchChrome, ORIGIN, scratch } from "./support/browser";
import { CLIENT_HOST } from "./support/client-site";
import {
  addMember,
  createGroup,
  MEMBER,
  newPage,
  registerApplication,
  removeMember,
  setUp,
  submitSignIn,
} from "./support/setup";
import { type ExampleClient, startClientFront, startExampleClient } from "./support/web-client";

// Two sites, as two real applications can be.
const HOSTS = [CLIENT_HOST, "client-two.test"] as const;
const DENIED = "Kauth denied access.";
const SIGN_IN_AGAIN = "Sign in again.";
const INCOMPLETE = "Sign-in could not be completed.";

interface Client {
  origin: string;
  groupId: string;
  app: ExampleClient;
}

let browser: Browser;
let kauthPort: number;
let close: () => Promise<void>;
const fronts: Awaited<ReturnType<typeof startClientFront>>[] = [];
const apps: ExampleClient[] = [];

test.beforeAll(async () => {
  for (const host of HOSTS) fronts.push(await startClientFront(env("KAUTH_E2E_DIR"), host));
  const chrome = await launchChrome(fronts);
  ({ browser, close } = chrome);
  kauthPort = chrome.proxy.port;
});

test.afterAll(async () => {
  for (const app of apps) app.close();
  await close?.();
  for (const front of fronts) await front.close();
});

/** Sees every authorization request of the browser, redirects included. */
async function watchAuthorize(page: Page) {
  const watch = {
    requests: 0,
    /** Kauth's answers that the browser got as a document. */
    documents: [] as number[],
    /** The client whose clock goes back to the real time when its request arrives. */
    frozen: undefined as Client | undefined,
    unreachable: false,
    reset() {
      watch.requests = 0;
      watch.documents = [];
    },
  };
  page.on("response", (response) => {
    const url = new URL(response.url());
    if (url.origin === ORIGIN && url.pathname === "/oidc/authorize") {
      watch.documents.push(response.status());
    }
  });
  const cdp = await page.context().newCDPSession(page);
  cdp.on("Fetch.requestPaused", async ({ requestId }) => {
    watch.requests += 1;
    watch.frozen?.app.setClock();
    watch.frozen = undefined;
    if (watch.unreachable) {
      // Not `ConnectionRefused`: Chrome reloads that error page by itself.
      await cdp.send("Fetch.failRequest", { requestId, errorReason: "BlockedByClient" });
    } else {
      await cdp.send("Fetch.continueRequest", { requestId });
    }
  });
  await cdp.send("Fetch.enable", {
    patterns: [{ urlPattern: `${ORIGIN}/oidc/authorize*`, requestStage: "Request" }],
  });
  return watch;
}

/** Only where the answer is 200 or 401: a `goto` that ends at Kauth would send `Strict` cookies. */
const accountStatus = async (page: Page, client: Client) =>
  (await page.goto(`${client.origin}/account`))?.status();

/** Compared only as booleans, so that a failure prints no value. */
const sessionCookie = async (page: Page, client: Client) =>
  (await page.context().cookies(client.origin)).find((c) => c.name === "__Host-session")?.value;

const identity = async (page: Page) => ({
  iss: await page.locator("#issuer").textContent(),
  sub: await page.locator("#subject").textContent(),
});

const shows = (page: Page, text: string) => expect(page.getByText(text)).toBeVisible();

/** From the client's home page, so that reaching `/account` means a new page. */
async function clickSignIn(page: Page, client: Client) {
  await page.goto(`${client.origin}/`);
  await page.getByRole("link", { name: "Sign in" }).click();
}

async function signIn(page: Page, client: Client) {
  await clickSignIn(page, client);
  await page.waitForURL(`${client.origin}/account`);
  await expect(page.getByRole("heading", { name: "Account" })).toBeVisible();
}

type Watch = Awaited<ReturnType<typeof watchAuthorize>>;

/** The client sees its deadline pass; Kauth and the exchange that follows run in real time. */
async function passDeadline(page: Page, watch: Watch, client: Client) {
  await page.goto(`${client.origin}/`);
  watch.reset();
  client.app.setClock(Date.now() + 300_000);
  watch.frozen = client;
  await page.evaluate(() => location.assign("/account"));
}

/** One silent authorization gives a new session and shows no Kauth page. */
async function renew(page: Page, watch: Watch, client: Client) {
  const before = await sessionCookie(page, client);
  await passDeadline(page, watch, client);
  await page.waitForURL(`${client.origin}/account`);
  await expect(page.getByRole("heading", { name: "Account" })).toBeVisible();
  expect(watch.requests).toBe(1);
  expect(watch.documents).toEqual([303]);
  const after = await sessionCookie(page, client);
  expect(after !== undefined && after !== before, "a new session cookie").toBe(true);
}

/** The deadline ends in a page that stays, with no session and no further request to Kauth. */
async function endsAt(page: Page, watch: Watch, client: Client, text: string) {
  await passDeadline(page, watch, client);
  await shows(page, text);
  // Long enough for a page that restarts sign-in by itself to have done so.
  await page.waitForTimeout(1_000);
  await shows(page, text);
  expect(await accountStatus(page, client)).toBe(401);
  expect(watch.requests).toBe(1);
}

test("two clients share one sign-in and each ends access at its own deadline", async () => {
  test.setTimeout(180_000);
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const first = await setUp(admin, member);
  const secondGroup = await createGroup(admin, "test-editors");
  await addMember(admin, secondGroup, first.memberId);
  const second = await registerApplication(
    admin,
    "test-board",
    `https://${HOSTS[1]}/callback`,
    secondGroup,
  );

  const start = async (at: 0 | 1, registered: typeof second, groupId: string) => {
    const app = await startExampleClient({
      ...registered,
      host: HOSTS[at],
      port: fronts[at]!.upstreamPort,
      kauthPort,
    });
    apps.push(app);
    return { origin: `https://${HOSTS[at]}`, groupId, app };
  };
  const one = await start(0, first, first.groupId);
  const two = await start(1, second, secondGroup);
  const watch = await watchAuthorize(member);
  const pairs = [
    [one, two],
    [two, one],
  ] as const;

  // 1. One passkey verification opens both applications.
  expect(await accountStatus(member, one)).toBe(401);
  await clickSignIn(member, one);
  await expect(member.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await submitSignIn(member, MEMBER);
  await member.waitForURL(`${one.origin}/account`);
  const who = { iss: ORIGIN, sub: first.memberId };
  expect(await identity(member)).toEqual(who);
  watch.reset();
  await signIn(member, two);
  expect(watch.documents, "no Kauth page").toEqual([303]);
  expect(await identity(member)).toEqual(who);
  const cookieOne = await sessionCookie(member, one);
  const cookieTwo = await sessionCookie(member, two);
  expect(cookieOne !== undefined && cookieTwo !== undefined, "both sessions").toBe(true);
  expect(cookieOne !== cookieTwo, "separate sessions").toBe(true);

  // 2. A local sign-out, through the form in Chrome, affects one client only.
  expect(await accountStatus(member, one)).toBe(200);
  await member.getByRole("button", { name: "Sign out of this application" }).click();
  await member.waitForURL(`${one.origin}/`);
  expect(await accountStatus(member, one)).toBe(401);
  expect(await accountStatus(member, two)).toBe(200);
  watch.reset();
  await signIn(member, one);
  expect(watch.documents, "no Kauth page").toEqual([303]);

  // 3. Activity does not move the deadline; at it, one silent authorization renews.
  for (const client of [one, two]) {
    client.app.setClock(Date.now() + 200_000);
    watch.reset();
    for (let visit = 0; visit < 3; visit += 1) {
      expect(await accountStatus(member, client)).toBe(200);
    }
    expect(watch.requests).toBe(0);
    await renew(member, watch, client);
    expect(await identity(member)).toEqual(who);
  }

  // 4. Access removed right after an authorization ends at the deadline, without a loop.
  for (const [removed, other] of pairs) {
    await renew(member, watch, removed);
    await removeMember(admin, removed.groupId, first.memberId);
    expect(await accountStatus(member, removed)).toBe(200);
    await endsAt(member, watch, removed, DENIED);
    await renew(member, watch, other);
    await addMember(admin, removed.groupId, first.memberId);
    await signIn(member, removed);
  }

  // 5. A renewal that fails ends access too, and the other client stays usable.
  for (const [client, other] of pairs) {
    // The browser cannot reach Kauth.
    watch.unreachable = true;
    await passDeadline(member, watch, client);
    await expect.poll(() => member.url()).toBe("chrome-error://chromewebdata/");
    await member.waitForTimeout(1_000);
    expect(await accountStatus(member, client)).toBe(401);
    expect(watch.requests).toBe(1);
    expect(await accountStatus(member, other)).toBe(200);
    watch.unreachable = false;
    await signIn(member, client);

    // The client cannot reach Kauth.
    await client.app.closeTunnel();
    await endsAt(member, watch, client, INCOMPLETE);
    expect(await accountStatus(member, other)).toBe(200);
    await client.app.reopenTunnel();
    await signIn(member, client);
  }

  // 6. Signing out at Kauth leaves the applications open until their deadlines.
  await member.goto(`${ORIGIN}/`);
  const ended = member.waitForResponse(
    (r) => r.url() === `${ORIGIN}/api/v1/session` && r.request().method() === "DELETE",
  );
  await member.getByRole("button", { name: "Sign out" }).click();
  expect((await ended).ok()).toBe(true);
  await expect(member.getByLabel("Username")).toBeEnabled();
  expect(await accountStatus(member, one)).toBe(200);
  expect(await accountStatus(member, two)).toBe(200);
  for (const client of [one, two]) {
    await endsAt(member, watch, client, SIGN_IN_AGAIN);
    await clickSignIn(member, client);
    await expect(member.getByRole("heading", { name: "Sign in" })).toBeVisible();
  }

  writeFileSync(
    scratch("two-clients.json"),
    JSON.stringify({ memberId: first.memberId, clientOne: first.clientId, clientTwo: second.clientId }),
    { mode: 0o600 },
  );
});
