import { readFileSync } from "node:fs";
import { expect, test, type Browser } from "@playwright/test";
import { GROUP_MESSAGES } from "../src/views/groups";
import {
  expectAbsentFromLog,
  expectStatus,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";

const NEW_MEMBER = "test-person";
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

const load = () => JSON.parse(readFileSync(scratch("groups.json"), "utf8"));
const count = (event: string) => logEvents().filter((e) => e.event === event).length;

test("keeps both memberships over a restart and removes only one", async () => {
  const { memberId, firstId, secondId } = load();
  const context = await browser.newContext({ storageState: scratch("admin.json") });
  const page = await context.newPage();
  expect((await page.goto(`${ORIGIN}/groups`))!.status()).toBe(200);
  await expect(page.locator("#groups strong")).toHaveText([FIRST, SECOND]);

  const title = page.locator("#members-title");
  const members = page.locator("#members li");
  const open = async (id: string, name: string) => {
    await page.locator(`#members-group-${id}`).click();
    await expect(title).toHaveText(`Members of ${name}`);
  };
  const expectOnlyMember = async () => {
    await expect(members).toHaveCount(1);
    await expect(members.locator(`#member-${memberId}`)).toHaveText(NEW_MEMBER);
  };

  await open(secondId, SECOND);
  await expectOnlyMember();
  await open(firstId, FIRST);
  await expectOnlyMember();
  await page.locator(`#remove-member-${memberId}`).click();
  await expectStatus(page, GROUP_MESSAGES.member_removed);
  await expect(page.locator("#no-members")).toBeVisible();
  await expect(members).toHaveCount(0);
  await open(secondId, SECOND);
  await expectOnlyMember();
  await context.close();
});

test("keeps names and codes out of the log", async () => {
  // Positive controls first: an empty log would pass the leak scan.
  await expect.poll(() => count("database_ready")).toBe(2);
  expect(count("group_created")).toBe(2);
  expect(count("group_member_added")).toBe(3);
  await expect.poll(() => count("group_member_removed")).toBe(2);
  expectAbsentFromLog(load().secrets);
});
