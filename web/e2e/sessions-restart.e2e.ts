import { readFileSync } from "node:fs";
import { expect, test, type Browser } from "@playwright/test";
import {
  expectAbsentFromLog,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

for (const [name, status, outcome] of [
  ["member-b", 401, "revoked"],
  ["member-a", 200, "untouched"],
] as const) {
  test(`the ${outcome} session answers ${status} after the restart`, async () => {
    const context = await browser.newContext({ storageState: scratch(`${name}.json`) });
    const names = (await context.cookies()).map((cookie) => cookie.name);
    expect(names, "the replayed cookie must be there").toContain("__Host-kauth_session");
    const page = await context.newPage();
    const read = page.waitForResponse((r) => r.url() === `${ORIGIN}/api/v1/session`);
    await page.goto(`${ORIGIN}/`);
    expect((await read).status()).toBe(status);
    await context.close();
  });
}

test("keeps usernames, codes, cookies and user agents out of the log", async () => {
  // Positive controls first: an empty log would pass the leak scan.
  const count = (event: string) => logEvents().filter((e) => e.event === event).length;
  await expect.poll(() => count("database_ready")).toBe(2);
  expect(count("account_created")).toBe(1);
  expect(count("session_revoked")).toBe(1);
  expectAbsentFromLog(JSON.parse(readFileSync(scratch("secrets.json"), "utf8")));
});
