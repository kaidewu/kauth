import { readFileSync } from "node:fs";
import { expect, test, type Browser } from "@playwright/test";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";
import {
  expectAbsentFromLog,
  expectStatus,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const NEW_ADMIN = "test-keeper";
const NEW_MEMBER = "test-person";
const UNKNOWN = "test-nobody";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

const load = (name: string) => JSON.parse(readFileSync(scratch(name), "utf8"));
const count = (event: string, reason?: string) =>
  logEvents().filter((e) => e.event === event && (!reason || e.reason === reason)).length;

async function replay(name: string) {
  const context = await browser.newContext({ storageState: scratch(`${name}.json`) });
  const names = (await context.cookies()).map((cookie) => cookie.name);
  expect(names, "the replayed cookie must be there").toContain("__Host-kauth_session");
  return { context, page: await context.newPage() };
}

for (const name of ["member-a", "member-b"]) {
  test(`the saved ${name} session stays ended after the restart`, async () => {
    const { context, page } = await replay(name);
    const read = page.waitForResponse((r) => r.url() === `${ORIGIN}/api/v1/session`);
    await page.goto(`${ORIGIN}/`);
    expect((await read).status()).toBe(401);
    await context.close();
  });
}

test("the administrator sees the renamed and disabled member", async () => {
  const { context, page } = await replay("admin");
  expect((await page.goto(`${ORIGIN}/console`))!.status()).toBe(200);
  await expect(page.locator("#signed-in-user")).toHaveText(NEW_ADMIN);
  const { memberId } = load("lifecycle.json");
  await expect(page.locator(`#accounts li:has(#account-${memberId})`)).toContainText(
    `${NEW_MEMBER} disabled`,
  );
  await context.close();
});

test("refuses the disabled member like an unknown name", async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  const submit = async (username: string) => {
    await page.goto(`${ORIGIN}/`);
    await page.getByLabel("Username").fill(username);
    await page.getByLabel("Username").press("Enter");
    await expectStatus(page, SIGN_IN_MESSAGES.rejected);
  };
  // Run 1 left one such denial in the same log.
  expect(count("sign_in_denied", "not_active")).toBe(1);
  await submit(NEW_MEMBER);
  await expect.poll(() => count("sign_in_denied", "not_active")).toBe(2);
  await submit(UNKNOWN);
  await expect.poll(() => count("sign_in_denied", "unknown_account")).toBe(2);
  await context.close();
});

test("the renamed administrator signs in with the original passkey", async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  const authenticator = await addVirtualAuthenticator(page, { hasResidentKey: false });
  await authenticator.importCredential(load("credential.json"));
  await page.goto(`${ORIGIN}/`);
  await page.getByLabel("Username").fill(NEW_ADMIN);
  await page.getByLabel("Username").press("Enter");
  await page.waitForURL(`${ORIGIN}/console`);
  await expect(page.locator("#signed-in-user")).toHaveText(NEW_ADMIN);
  await context.close();
});

test("keeps usernames and codes out of the log", async () => {
  // Positive controls first: an empty log would pass the leak scan.
  await expect.poll(() => count("database_ready")).toBe(2);
  expect(count("account_created")).toBe(1);
  expect(count("account_renamed")).toBeGreaterThan(0);
  expect(count("account_disabled")).toBeGreaterThan(0);
  expect(count("account_email_set")).toBeGreaterThan(0);
  expectAbsentFromLog([...load("lifecycle.json").secrets, UNKNOWN]);
});
