import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type BrowserContext, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-operator";
const MEMBER = "test-member";
const WINDOWS_CHROME =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";
const ANDROID_CHROME =
  "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Mobile Safari/537.36";
const SESSION_COOKIE = "__Host-kauth_session";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

async function newPerson(userAgent?: string) {
  const context = await browser.newContext({ userAgent });
  const page = await context.newPage();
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

async function signInMember(page: Page) {
  await page.goto(`${ORIGIN}/`);
  await submit(page, MEMBER);
  await expect(page.locator("#signed-in-user")).toHaveText(MEMBER);
}

const sessionStatus = (page: Page) =>
  page.evaluate(async () => (await fetch("/api/v1/session")).status);

async function sessionCookie(context: BrowserContext) {
  const cookie = (await context.cookies()).find((c) => c.name === SESSION_COOKIE);
  if (!cookie) throw new Error("no session cookie");
  return cookie.value;
}

const save = (name: string, value: unknown) =>
  writeFileSync(scratch(name), JSON.stringify(value), { mode: 0o600 });

async function accountId(page: Page, username: string) {
  const name = page.locator("#accounts strong").getByText(username, { exact: true });
  return (await name.getAttribute("id"))!.replace("account-", "");
}

test("revokes one of two browsers of an account", async () => {
  const admin = await newPerson();
  const a = await newPerson(WINDOWS_CHROME);
  const b = await newPerson(ANDROID_CHROME);
  const screen = admin.page;

  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(screen, ADMIN, bootstrap.code!);
  await screen.goto(`${ORIGIN}/`);
  await submit(screen, ADMIN);
  await screen.waitForURL(`${ORIGIN}/console`);
  await screen.getByRole("button", { name: "New user" }).click();
  await screen.getByLabel("Username").fill(MEMBER);
  await screen.getByRole("button", { name: "Create user" }).click();
  await expectStatus(screen, CONSOLE_MESSAGES.created);
  const code = (await screen.locator("#activation-code").textContent()) ?? "";
  expect(code.length > 0, "a code is shown").toBe(true);

  await enroll(a.page, MEMBER, code);
  await signInMember(a.page);
  // Exported after A signed in, so B holds the newest counter and A never signs in again.
  const credentials = await a.authenticator.credentials();
  expect(credentials.length).toBe(1);
  await b.authenticator.importCredential(credentials[0]!);
  await signInMember(b.page);

  await screen.reload();
  await expect(screen.locator("#signed-in-user")).toHaveText(ADMIN);
  const adminId = await accountId(screen, ADMIN);
  const memberId = await accountId(screen, MEMBER);
  const panel = screen.locator("#session-panel");
  const name = screen.locator("#record-name");
  const rows = screen.locator("#sessions li");
  const row = (client: string) => rows.filter({ hasText: client });

  const openSessions = async (id: string, username: string) => {
    const read = screen.waitForResponse(
      (r) => r.url() === `${ORIGIN}/api/v1/accounts/${id}/sessions`,
    );
    await screen.locator(`#open-account-${id}`).click();
    const response = await read;
    expect(response.status()).toBe(200);
    await expect(name).toHaveText(username);
    await expect(name).toBeFocused();
    await expect(panel).toBeVisible();
    return response.text();
  };

  await openSessions(adminId, ADMIN);
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText("This browser");
  await expect(rows.getByRole("button")).toHaveCount(0);

  const body = await openSessions(memberId, MEMBER);
  const cookies = [
    await sessionCookie(admin.context),
    await sessionCookie(a.context),
    await sessionCookie(b.context),
  ];
  // Booleans, so that a failure cannot print a cookie value.
  expect(cookies.map((value) => body.includes(value))).toEqual([false, false, false]);
  await expect(rows).toHaveCount(2);
  for (const client of ["Chrome on Windows", "Chrome on Android"]) {
    const item = row(client);
    await expect(item.locator("strong")).toHaveText(client);
    await expect(item).toContainText(/Signed in .+Last used .+/);
    await expect(item.locator("time")).toHaveCount(2);
    const signedIn = await item.locator(`[id^="signed-in-"]`).textContent();
    const spaced = (text: string) => text.replace(/\s+/g, " ");
    await expect(item.getByRole("button")).toHaveAccessibleName(
      spaced(`Revoke ${client} ${signedIn}`),
    );
  }

  save("member-a.json", await a.context.storageState());
  save("member-b.json", await b.context.storageState());

  await row("Chrome on Android").getByRole("button").click();
  await expectStatus(screen, CONSOLE_MESSAGES.session_revoked);
  await expect(rows).toHaveCount(1);
  await expect(rows.locator("strong")).toHaveText("Chrome on Windows");

  expect(await sessionStatus(b.page)).toBe(401);
  expect(await sessionStatus(a.page)).toBe(200);
  await b.page.reload();
  await expect(b.page.getByRole("button", { name: "Sign in with passkey" })).toBeVisible();

  await signInMember(b.page);
  expect(await sessionStatus(b.page)).toBe(200);
  await openSessions(memberId, MEMBER);
  await expect(rows).toHaveCount(2);
  await expect(row("Chrome on Android")).toHaveCount(1);
  expect(await sessionStatus(a.page)).toBe(200);

  cookies.push(await sessionCookie(b.context));
  save("secrets.json", [
    ...[ADMIN, MEMBER, bootstrap.code!, code].flatMap((value) => [
      value,
      value.replaceAll("-", ""),
    ]),
    ...cookies,
    WINDOWS_CHROME,
    ANDROID_CHROME,
    await screen.evaluate(() => navigator.userAgent),
  ]);

  for (const person of [admin, a, b]) await person.context.close();
});
