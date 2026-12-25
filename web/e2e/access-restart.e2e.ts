import { readFileSync } from "node:fs";
import { expect, test, type Browser } from "@playwright/test";
import { APPLICATION_MESSAGES } from "../src/views/applications";
import {
  expectAbsentFromLog,
  expectStatus,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";

const FIRST = "test-readers";
const SECOND = "test-writers";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

const load = () => JSON.parse(readFileSync(scratch("access.json"), "utf8"));
const count = (event: string) => logEvents().filter((e) => e.event === event).length;

test("keeps the assignments over a restart and removes both from one application", async () => {
  const { firstId, secondId, wikiId, photosId } = load();
  const context = await browser.newContext({ storageState: scratch("admin.json") });
  const page = await context.newPage();
  expect((await page.goto(`${ORIGIN}/applications`))!.status()).toBe(200);

  const title = page.locator("#allowed-title");
  const allowed = page.locator("#allowed strong");
  const form = page.locator("#allow-group");
  const none = page.locator("#no-allowed");
  const noCandidates = page.locator("#no-candidates");
  const open = async (clientId: string, name: string) => {
    await page.locator(`#allowed-groups-${clientId}`).click();
    await expect(title).toHaveText(`Allowed groups of ${name}`);
    await expect(title).toBeFocused();
  };
  const remove = async (groupId: string) => {
    await page.locator(`#remove-${groupId}`).click();
    await expectStatus(page, APPLICATION_MESSAGES.group_removed);
  };

  await open(photosId, "test-photos");
  await expect(allowed).toHaveText([SECOND]);
  await open(wikiId, "test-wiki");
  await expect(allowed).toHaveText([FIRST, SECOND]);
  await expect(form).toBeHidden();
  await expect(noCandidates).toBeVisible();

  await remove(firstId);
  await expect(allowed).toHaveText([SECOND]);
  await expect(form).toBeVisible();
  await expect(noCandidates).toBeHidden();
  await remove(secondId);
  await expect(allowed).toHaveCount(0);
  await expect(none).toHaveText("No allowed groups. Nobody can enter this application.");
  await expect(none).toBeVisible();

  await open(photosId, "test-photos");
  await expect(allowed).toHaveText([SECOND]);
  await expect(none).toBeHidden();
  await context.close();
});

test("logs the assignment changes without names or secrets", async () => {
  // Positive controls first: an empty log would pass the leak scan.
  await expect.poll(() => count("database_ready")).toBe(2);
  expect(count("application_registered")).toBe(2);
  expect(count("application_group_added")).toBe(3);
  await expect.poll(() => count("application_group_removed")).toBe(2);
  expectAbsentFromLog(load().secrets);
});
