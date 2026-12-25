import { readFileSync } from "node:fs";
import { expect, test, type Browser } from "@playwright/test";
import {
  expectAbsentFromLog,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";

interface Saved {
  id: string;
  name: string;
  callbacks: string[];
  secret: string;
}

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

const load = (): { wiki: Saved; photos: Saved; secrets: string[] } =>
  JSON.parse(readFileSync(scratch("applications.json"), "utf8"));
const count = (event: string) => logEvents().filter((e) => e.event === event).length;

test("keeps ids, names and callbacks over a restart and shows no secret", async () => {
  const { wiki, photos } = load();
  const context = await browser.newContext({ storageState: scratch("admin.json") });
  const page = await context.newPage();
  expect((await page.goto(`${ORIGIN}/applications`))!.status()).toBe(200);

  const rows = page.locator("#applications li");
  await expect(rows.locator("strong")).toHaveText([photos.name, wiki.name]);
  for (const { id, name, callbacks } of [photos, wiki]) {
    await rows.getByRole("button", { name }).click();
    await expect(page.locator("#allowed-application")).toHaveText(name);
    await expect(page.locator("#client-id")).toHaveText(id);
    await expect(page.locator("#callbacks li")).toHaveText(callbacks);
  }
  await expect(page.locator("#registration")).toBeHidden();
  const html = await page.content();
  expect([wiki, photos].some(({ secret }) => html.includes(secret))).toBe(false);
  await context.close();
});

test("keeps names, callbacks and secrets out of the log", async () => {
  // Positive controls first: an empty log would pass the leak scan.
  await expect.poll(() => count("database_ready")).toBe(2);
  expect(count("application_registered")).toBe(2);
  expectAbsentFromLog(load().secrets);
});
