import { expect, test, type Browser, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import {
  expectAbsentFromLog,
  expectStatus,
  launchChrome,
  logEvents,
  ORIGIN,
} from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-admin-accounts";
const MEMBER = "test-member";
const INTRUDER = "test-intruder";
const ACCOUNTS = "/api/v1/accounts";
const CODE_FORMAT = /^[0-9a-z]{4}(-[0-9a-z]{4}){3}$/i;

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

async function newPerson() {
  const context = await browser.newContext();
  const page = await context.newPage();
  await addVirtualAuthenticator(page, { hasResidentKey: false });
  return { context, page };
}

// Codes are never passed to a locator assertion, and a failed fill is rethrown
// without Playwright's call log: both would print them.
async function enroll(page: Page, username: string, code: string, message: string) {
  await page.goto(`${ORIGIN}/enroll`);
  await page.getByLabel("Username").fill(username);
  const field = page.getByLabel("One-time code");
  await expect(field).toBeEnabled();
  await field.fill(code).catch(() => {
    throw new Error("could not fill the code");
  });
  await field.press("Enter");
  await expectStatus(page, message);
}

async function signIn(page: Page, username: string) {
  await page.goto(`${ORIGIN}/`);
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Username").press("Enter");
}

async function shownCode(page: Page) {
  const code = (await page.locator("#activation-code").textContent()) ?? "";
  expect(CODE_FORMAT.test(code), "a code is shown").toBe(true);
  expect(await page.locator("#activation").isVisible()).toBe(true);
  return code;
}

const bothForms = (code: string) => [code, code.replaceAll("-", "")];

test("an administrator creates a member who enrolls and has no console access", async () => {
  const admin = await newPerson();
  const member = await newPerson();

  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(admin.page, ADMIN, bootstrap.code!, STATUS_MESSAGES.registered);
  await signIn(admin.page, ADMIN);
  await admin.page.waitForURL(`${ORIGIN}/console`);

  const row = admin.page.locator("#accounts li").filter({ hasText: MEMBER });
  const newCode = admin.page.getByRole("button", { name: `New code ${MEMBER}` });
  const created = admin.page.waitForResponse(
    (r) => r.url() === `${ORIGIN}${ACCOUNTS}` && r.request().method() === "POST",
  );
  await admin.page.getByRole("button", { name: "New user" }).click();
  await admin.page.getByLabel("Username").fill(MEMBER);
  await admin.page.getByRole("button", { name: "Create user" }).click();
  const response = await created;
  expect(response.status()).toBe(201);
  const memberId: string = (await response.json()).account.id;
  await expectStatus(admin.page, CONSOLE_MESSAGES.created);
  await expect(row).toContainText(`${MEMBER} pending`);
  const first = await shownCode(admin.page);

  await newCode.click();
  await expectStatus(admin.page, CONSOLE_MESSAGES.reissued);
  const second = await shownCode(admin.page);
  expect(first !== second, "reissue shows another code").toBe(true);

  await enroll(member.page, MEMBER, first, STATUS_MESSAGES.rejected);
  await enroll(member.page, MEMBER, second, STATUS_MESSAGES.registered);
  expect((await member.context.cookies()).map((c) => c.name)).not.toContain(
    "__Host-kauth_session",
  );
  await signIn(member.page, MEMBER);
  await expect(member.page.locator("#no-console")).toBeVisible();
  await expect(member.page.locator("#console-link")).toBeHidden();
  expect(member.page.url()).toBe(`${ORIGIN}/`);

  expect((await member.page.goto(`${ORIGIN}/console`))!.status()).toBe(403);
  await member.page.goto(`${ORIGIN}/`);
  const refused = await member.page.evaluate(
    async ({ path, id, username }) => {
      const status = async (url: string, init?: RequestInit) => (await fetch(url, init)).status;
      return [
        await status(path),
        await status(path, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ username }),
        }),
        await status(`${path}/${id}/activation-code`, { method: "POST" }),
      ];
    },
    { path: ACCOUNTS, id: memberId, username: INTRUDER },
  );
  expect(refused).toEqual([403, 403, 403]);

  await admin.page.reload();
  await expect(row).toContainText(`${MEMBER} active`);
  await expect(newCode).toHaveCount(0);
  expect(await admin.page.locator("#activation").isHidden()).toBe(true);
  const content = await admin.page.content();
  expect([first, second].flatMap(bothForms).some((code) => content.includes(code))).toBe(false);

  // Positive controls first: an empty log would pass the leak scan.
  const count = (event: string) => logEvents().filter((e) => e.event === event).length;
  await expect.poll(() => count("sign_in_completed")).toBe(2);
  expect(count("account_created")).toBe(1);
  expect(count("activation_code_issued")).toBe(2);
  expect(count("enrollment_completed")).toBe(2);
  const reasons = (event: string) =>
    logEvents().flatMap((e) => (e.event === event ? [e.reason] : []));
  expect(reasons("enrollment_denied")).toEqual(["wrong_code"]);
  // The console page and the three API calls, none of them refused for the origin.
  expect(reasons("access_denied")).toEqual(Array(4).fill("not_administrator"));
  expectAbsentFromLog([
    ...[bootstrap.code!, first, second].flatMap(bothForms),
    ADMIN,
    MEMBER,
    INTRUDER,
  ]);
  await admin.context.close();
  await member.context.close();
});
