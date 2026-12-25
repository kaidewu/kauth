import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type BrowserContext, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";
import {
  expectAbsentFromLog,
  expectStatus,
  HOST,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const USERNAME = "test-admin-signin";
const OPTIONS = "/api/v1/sign-in/options";
const CREDENTIAL = "/api/v1/sign-in/credential";
const SESSION = "/api/v1/session";
const SESSION_COOKIE = "__Host-kauth_session";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

/** Collects every value that must never reach the logs. */
function watch(page: Page) {
  const secrets: string[] = [USERNAME];
  const pending: Promise<void>[] = [];
  const seen = { secrets, finishes: 0, settle: () => Promise.all(pending) };
  page.on("request", (request) => {
    if (!request.url().endsWith(CREDENTIAL)) return;
    seen.finishes += 1;
    const { credential } = request.postDataJSON();
    secrets.push(credential.id, credential.rawId, credential.response.signature);
  });
  page.on("response", (response) => {
    pending.push(
      (async () => {
        const cookies = (await response.allHeaders())["set-cookie"] ?? "";
        for (const [, value] of cookies.matchAll(/__Host-kauth_\w+=([0-9a-f]{64})/g)) {
          secrets.push(value!);
        }
        if (response.url().endsWith(OPTIONS) && response.ok()) {
          secrets.push((await response.json()).options.publicKey.challenge);
        }
      })(),
    );
  });
  return seen;
}

async function submit(page: Page, username = USERNAME) {
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Username").press("Enter");
}

async function signIn(page: Page) {
  await page.goto(`${ORIGIN}/`);
  await submit(page);
  await page.waitForURL(`${ORIGIN}/console`);
  await expect(page.locator("#signed-in-user")).toHaveText(USERNAME);
}

async function sessionCookie(context: BrowserContext) {
  const cookie = (await context.cookies()).find((c) => c.name === SESSION_COOKIE);
  if (!cookie) return undefined;
  // The value is dropped so that a failed assertion cannot print it.
  return { ...cookie, value: undefined };
}

async function saveState(context: BrowserContext, name: string) {
  expect(await sessionCookie(context)).toBeDefined();
  await context.storageState({ path: scratch(`${name}.json`) });
}

test("signs in with a verified passkey and signs out", async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  const seen = watch(page);
  const authenticator = await addVirtualAuthenticator(page, { hasResidentKey: false });
  const button = page.getByRole("button", { name: "Sign in with passkey" });

  const { status, code } = runKauth("bootstrap-admin", USERNAME);
  expect(status).toBe(0);
  seen.secrets.push(code!, code!.replaceAll("-", ""));
  await page.goto(`${ORIGIN}/enroll`);
  await page.getByLabel("Username").fill(USERNAME);
  await page.getByLabel("One-time code").fill(code!);
  await page.getByLabel("One-time code").press("Enter");
  await expectStatus(page, STATUS_MESSAGES.registered);
  const credentials = await authenticator.credentials();
  expect(credentials.map((c) => c.isResidentCredential)).toEqual([false]);

  await page.goto(`${ORIGIN}/`);
  await submit(page, "test-nobody");
  await expectStatus(page, SIGN_IN_MESSAGES.rejected);

  await page.route(`**${OPTIONS}`, (route) =>
    route.fulfill({ status: 503, json: { error: "unavailable" } }),
  );
  await submit(page);
  await expectStatus(page, SIGN_IN_MESSAGES.unavailable);
  await page.unroute(`**${OPTIONS}`);

  await authenticator.setUserVerified(false);
  await submit(page);
  await expectStatus(page, SIGN_IN_MESSAGES.cancelled);
  expect(seen.finishes, "the browser must refuse without user verification").toBe(0);
  await expect(button).toBeEnabled();

  await authenticator.setUserVerified(true);
  await authenticator.setBadUserVerification(true);
  const refused = page.waitForResponse((response) => response.url().endsWith(CREDENTIAL));
  await submit(page);
  expect((await refused).status()).toBe(403);
  await expectStatus(page, SIGN_IN_MESSAGES.rejected);
  await authenticator.setBadUserVerification(false);

  await page.route(`**${CREDENTIAL}`, (route) => route.abort());
  await submit(page);
  await expectStatus(page, SIGN_IN_MESSAGES.lost_answer);
  await page.unroute(`**${CREDENTIAL}`);
  expect(await sessionCookie(context)).toBeUndefined();

  // First session: stays active across the restart.
  await signIn(page);
  expect(await sessionCookie(context)).toEqual({
    name: SESSION_COOKIE,
    domain: HOST,
    path: "/",
    secure: true,
    httpOnly: true,
    sameSite: "Lax",
    expires: -1,
  });
  expect(await page.evaluate(() => document.cookie)).toBe("");
  expect(await page.evaluate(() => localStorage.length + sessionStorage.length)).toBe(0);
  await saveState(context, "active");

  const signOut = page.getByRole("button", { name: "Sign out" });
  await page.route(`**${SESSION}`, (route) =>
    route.request().method() === "DELETE"
      ? route.fulfill({ status: 503, json: { error: "unavailable" } })
      : route.fallback(),
  );
  await signOut.click();
  await expectStatus(page, CONSOLE_MESSAGES.sign_out_unconfirmed);
  await expect(signOut).toBeEnabled();
  await page.unroute(`**${SESSION}`);

  // Playwright disables the back-forward cache, so the restore event is synthetic.
  await context.clearCookies();
  await page.evaluate(() =>
    dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true })),
  );
  await page.waitForURL(`${ORIGIN}/`);

  // Second session: saved before sign-out clears the cookie, then replayed after it.
  await signIn(page);
  await saveState(context, "ended");
  await signOut.click();
  await page.waitForURL(`${ORIGIN}/`);
  await expect(button).toBeEnabled();
  expect(await sessionCookie(context)).toBeUndefined();

  // Third session: the harness ages it while the service is down.
  await signIn(page);
  await saveState(context, "expired");

  await seen.settle();
  writeFileSync(scratch("secrets.json"), JSON.stringify(seen.secrets), { mode: 0o600 });
  // Positive controls first: an empty log would pass the leak scan.
  const count = (event: string) => logEvents().filter((e) => e.event === event).length;
  await expect.poll(() => count("sign_in_completed")).toBe(3);
  expect(count("session_ended")).toBe(1);
  const denials = logEvents().filter((e) => e.event === "sign_in_denied");
  expect(denials.map((e) => e.reason)).toEqual(["unknown_account", "passkey_invalid"]);
  // Username, two code forms, and per completed sign-in at least six values.
  expect(seen.secrets.length).toBeGreaterThan(20);
  expectAbsentFromLog(seen.secrets);
  await context.close();
});

test("disables sign-in in a browser without the passkey JSON helpers", async () => {
  const context = await browser.newContext();
  await context.addInitScript(() => {
    Reflect.deleteProperty(PublicKeyCredential, "parseRequestOptionsFromJSON");
  });
  const page = await context.newPage();
  await page.goto(`${ORIGIN}/`);
  await expect(page.getByRole("status")).toHaveText(SIGN_IN_MESSAGES.unsupported);
  await expect(page.getByLabel("Username")).toBeDisabled();
  await context.close();
});
