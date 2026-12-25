import { expect, test, type Browser, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { PASSKEY_MESSAGES } from "../src/views/passkeys";
import {
  expectAbsentFromLog,
  expectStatus,
  forcedSignIn,
  launchChrome,
  logEvents,
  ORIGIN,
  SIGN_IN_CREDENTIAL,
} from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-operator";
const MEMBER = "test-member";
const PASSKEYS = "/api/v1/passkeys";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

/** Every value that must never reach the logs. */
const secrets: string[] = [ADMIN, MEMBER];
const pending: Promise<void>[] = [];

function watch(page: Page) {
  page.on("request", (request) => {
    if (request.method() !== "POST") return;
    const credential = request.postDataJSON()?.credential;
    if (!credential) return;
    const { signature, attestationObject } = credential.response;
    const values = [credential.id, credential.rawId, signature, attestationObject];
    secrets.push(...values.filter(Boolean));
  });
  page.on("response", (answer) => {
    pending.push(
      (async () => {
        const cookies = (await answer.allHeaders())["set-cookie"] ?? "";
        for (const [, value] of cookies.matchAll(/__Host-kauth_\w+=([0-9a-f]{64})/g)) {
          secrets.push(value!);
        }
        const path = new URL(answer.url()).pathname;
        if (!path.startsWith("/api/v1/") || !/(options|verification)$/.test(path)) return;
        if (answer.ok()) secrets.push((await answer.json()).options.publicKey.challenge);
      })(),
    );
  });
}

async function newPerson() {
  const context = await browser.newContext();
  const page = await context.newPage();
  watch(page);
  const authenticator = await addVirtualAuthenticator(page, { hasResidentKey: false });
  return { context, page, authenticator };
}

// A failed fill is rethrown without Playwright's call log, which would print the code.
async function enroll(page: Page, username: string, code: string) {
  await page.goto(`${ORIGIN}/enroll`);
  await page.getByLabel("Username").fill(username);
  const field = page.getByLabel("One-time code");
  await expect(field).toBeEnabled();
  await field.fill(code).catch(() => {
    throw new Error("could not fill the code");
  });
  await field.press("Enter");
  await expectStatus(page, STATUS_MESSAGES.registered);
}

async function submit(page: Page, username: string) {
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Username").press("Enter");
}

/** CDP gives standard base64, WebAuthn JSON uses unpadded base64url. */
const base64url = (value: string) => Buffer.from(value, "base64").toString("base64url");

const response = (page: Page, path: string) =>
  page.waitForResponse((r) => new URL(r.url()).pathname === path);

const sessionStatus = (page: Page) =>
  page.evaluate(async () => (await fetch("/api/v1/session")).status);

test("replaces a passkey and the removed one no longer signs in", async () => {
  const admin = await newPerson();
  const p = await newPerson();

  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(admin.page, ADMIN, bootstrap.code!);
  await admin.page.goto(`${ORIGIN}/`);
  await submit(admin.page, ADMIN);
  await admin.page.waitForURL(`${ORIGIN}/console`);
  await admin.page.getByRole("button", { name: "New user" }).click();
  await admin.page.getByLabel("Username").fill(MEMBER);
  await admin.page.getByRole("button", { name: "Create user" }).click();
  await expectStatus(admin.page, CONSOLE_MESSAGES.created);
  const code = (await admin.page.locator("#activation-code").textContent()) ?? "";
  expect(code.length > 0, "a code is shown").toBe(true);

  const page = p.page;
  const rows = page.locator("#passkeys li");
  const removeButtons = page.getByRole("button", { name: /^Remove/ });
  await enroll(page, MEMBER, code);
  await page.goto(`${ORIGIN}/`);
  await submit(page, MEMBER);
  await page.getByRole("link", { name: "Manage your passkeys" }).click();
  await page.waitForURL(`${ORIGIN}/passkeys`);
  await expect(rows).toHaveCount(1);
  await expect(removeButtons).toHaveCount(0);
  await expect(page.locator("#only-passkey")).toBeVisible();

  const optionsAnswer = response(page, `${PASSKEYS}/options`);
  await page.getByRole("button", { name: "Add a passkey" }).click();
  await expectStatus(page, PASSKEY_MESSAGES.confirmed);
  const creation = (await (await optionsAnswer).json()).options.publicKey;
  // Exported after the confirmation so that the counter is current. Never assert on the object:
  // a failure would print its private key.
  const [first] = await p.authenticator.credentials();
  const firstId = base64url(first!.credentialId);
  const excluded: string[] = creation.excludeCredentials.map((c: { id: string }) => c.id);
  expect(excluded).toEqual([firstId]);
  await p.authenticator.replace();
  await page.getByRole("button", { name: "Create passkey" }).click();
  await expectStatus(page, PASSKEY_MESSAGES.added);
  await expect(rows).toHaveCount(2);

  const q = await newPerson();
  await q.authenticator.importCredential(first!);
  await q.page.goto(`${ORIGIN}/`);
  expect(await forcedSignIn(q.page, MEMBER, firstId), "positive control").toBe(200);
  expect(await sessionStatus(q.page)).toBe(200);

  const [other] = await p.authenticator.credentials();
  const secondId = base64url(other!.credentialId);
  expect(secondId).not.toBe(firstId);
  const signOut = page.getByRole("button", { name: "Sign out" });
  const signInWithSecond = async () => {
    await signOut.click();
    await page.waitForURL(`${ORIGIN}/`);
    const request = page.waitForRequest((r) => r.url() === `${ORIGIN}${SIGN_IN_CREDENTIAL}`);
    const answer = response(page, SIGN_IN_CREDENTIAL);
    await submit(page, MEMBER);
    expect((await request).postDataJSON().credential.rawId).toBe(secondId);
    expect((await answer).status()).toBe(200);
    await expect(page.locator("#signed-in-user")).toHaveText(MEMBER);
  };
  await signInWithSecond();

  await page.getByRole("link", { name: "Manage your passkeys" }).click();
  await expect(rows).toHaveCount(2);
  const changes: string[] = [];
  page.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith(PASSKEYS) && request.method() !== "GET") changes.push(pathname);
  });
  // The list is ordered by creation, so the first row is the older passkey.
  const removeOlder = rows.first().getByRole("button", { name: /^Remove/ });
  const dialog = page.locator("#remove-dialog");
  const cancel = dialog.getByRole("button", { name: "Cancel" });
  await removeOlder.click();
  await expect(cancel).toBeFocused();
  await cancel.click();
  await expect(dialog).toBeHidden();
  expect(changes).toEqual([]);

  await removeOlder.click();
  const offered = page.waitForResponse((r) => r.url().endsWith("/verification"));
  const removal = page.waitForRequest((r) => r.url().endsWith("/removal"));
  await dialog.getByRole("button", { name: "Remove passkey" }).click();
  const { publicKey } = (await (await offered).json()).options;
  expect(publicKey.allowCredentials.map((c: { id: string }) => c.id)).toEqual([secondId]);
  expect((await removal).postDataJSON().credential.rawId).toBe(secondId);
  await expectStatus(page, PASSKEY_MESSAGES.removed);
  await expect(rows).toHaveCount(1);
  await expect(removeButtons).toHaveCount(0);

  expect(await sessionStatus(page)).toBe(200);
  expect(await sessionStatus(q.page)).toBe(401);

  const denials = () =>
    logEvents().filter((e) => e.event === "sign_in_denied" && e.reason === "passkey_invalid")
      .length;
  const denialsBefore = denials();
  // Q still holds its dead session cookie, which would hide whether a new one is set.
  await q.context.clearCookies();
  await q.page.goto(`${ORIGIN}/`);
  const sent = q.page.waitForRequest((r) => r.url() === `${ORIGIN}${SIGN_IN_CREDENTIAL}`);
  expect(await forcedSignIn(q.page, MEMBER, firstId), "removed credential").toBe(403);
  expect((await sent).postDataJSON().credential.rawId).toBe(firstId);
  await expect.poll(denials).toBe(denialsBefore + 1);
  const names = (await q.context.cookies()).map((c) => c.name);
  expect(names).not.toContain("__Host-kauth_session");

  await page.goto(`${ORIGIN}/`);
  await signInWithSecond();

  await Promise.all(pending);
  const count = (event: string) => logEvents().filter((e) => e.event === event).length;
  // Positive controls first: an empty log would pass the leak scan.
  await expect.poll(() => count("sign_in_completed")).toBe(5);
  expect(count("passkey_added")).toBe(1);
  expect(count("passkey_removed")).toBe(1);
  secrets.push(bootstrap.code!, bootstrap.code!.replaceAll("-", ""));
  secrets.push(code, code.replaceAll("-", ""));
  for (const { credentialId } of [first!, other!]) {
    secrets.push(credentialId, base64url(credentialId));
  }
  expect(secrets.length).toBeGreaterThan(40);
  expectAbsentFromLog(secrets);
  for (const context of [admin.context, p.context, q.context]) await context.close();
});
