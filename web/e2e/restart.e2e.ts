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

/** Opens `/console` with the cookies saved before the restart. */
async function openConsole(name: string) {
  const context = await browser.newContext({ storageState: scratch(`${name}.json`) });
  const names = (await context.cookies()).map((cookie) => cookie.name);
  expect(names, "the replayed cookie must be there").toContain("__Host-kauth_session");
  const page = await context.newPage();
  const response = await page.goto(`${ORIGIN}/console`);
  return { context, page, response: response! };
}

test("an active session still opens the console after the restart", async () => {
  const { context, page, response } = await openConsole("active");
  expect(response.status()).toBe(200);
  expect(page.url()).toBe(`${ORIGIN}/console`);
  await expect(page.locator("#identity")).toBeVisible();
  await context.close();
});

for (const name of ["ended", "expired"]) {
  test(`an ${name} session does not open the console after the restart`, async () => {
    const { context, page, response } = await openConsole(name);
    const redirected = response.request().redirectedFrom();
    expect((await redirected?.response())?.status()).toBe(303);
    expect(page.url()).toBe(`${ORIGIN}/`);
    await expect(page.getByLabel("Username")).toBeEnabled();
    await context.close();
  });
}

test("keeps secrets out of the log after the restart", async () => {
  // Positive control from the restarted process: the log already holds the first run.
  const starts = () => logEvents().filter((e) => e.event === "database_ready").length;
  await expect.poll(starts).toBe(2);
  expectAbsentFromLog(JSON.parse(readFileSync(scratch("secrets.json"), "utf8")));
});
