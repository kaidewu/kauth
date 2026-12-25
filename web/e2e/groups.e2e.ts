import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { GROUP_MESSAGES } from "../src/views/groups";
import { expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-operator";
const MEMBER = "test-member";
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

async function accountId(page: Page, username: string) {
  const name = page.locator("#accounts strong").getByText(username, { exact: true });
  return (await name.getAttribute("id"))!.replace("account-", "");
}

test("creates two groups and keeps the member in both across a rename", async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  await addVirtualAuthenticator(page, { hasResidentKey: false });

  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await page.goto(`${ORIGIN}/enroll`);
  await page.getByLabel("Username").fill(ADMIN);
  const field = page.getByLabel("One-time code");
  await expect(field).toBeEnabled();
  // Rethrown without Playwright's call log, which would print the code.
  await field.fill(bootstrap.code!).catch(() => {
    throw new Error("could not fill the code");
  });
  await field.press("Enter");
  await expectStatus(page, STATUS_MESSAGES.registered);
  await page.goto(`${ORIGIN}/`);
  await page.getByLabel("Username").fill(ADMIN);
  await page.getByLabel("Username").press("Enter");
  await page.waitForURL(`${ORIGIN}/console`);

  await page.getByRole("button", { name: "New user" }).click();
  await page.getByLabel("Username").fill(MEMBER);
  await page.getByRole("button", { name: "Create user" }).click();
  await expectStatus(page, CONSOLE_MESSAGES.created);
  const code = (await page.locator("#activation-code").textContent()) ?? "";
  expect(code.length > 0, "a code is shown").toBe(true);
  const adminId = await accountId(page, ADMIN);
  const memberId = await accountId(page, MEMBER);

  await page.getByRole("link", { name: "Groups" }).click();
  await expect(page.locator("#no-groups")).toBeVisible();
  const createGroup = async (name: string) => {
    await page.getByRole("button", { name: "New group" }).click();
    await page.getByLabel("Name", { exact: true }).fill(name);
    await page.getByRole("button", { name: "Create group" }).click();
    await expectStatus(page, GROUP_MESSAGES.created);
    const label = page.locator("#groups strong").getByText(name, { exact: true });
    return (await label.getAttribute("id"))!.replace("group-", "");
  };
  const firstId = await createGroup(FIRST);
  const secondId = await createGroup(SECOND);

  const title = page.locator("#members-title");
  const members = page.locator("#members li");
  const form = page.locator("#add-member");
  const open = async (id: string, name: string) => {
    await page.locator(`#members-group-${id}`).click();
    await expect(title).toHaveText(`Members of ${name}`);
    await expect(title).toBeFocused();
  };
  const add = async (accountId: string) => {
    await page.getByLabel("User", { exact: true }).selectOption(accountId);
    await page.getByRole("button", { name: "Add member" }).click();
    await expectStatus(page, GROUP_MESSAGES.member_added);
  };

  await open(firstId, FIRST);
  await expect(page.locator("#no-members")).toBeVisible();
  await expect(members).toHaveCount(0);
  await expect(page.locator("#new-member option")).toHaveText([MEMBER, ADMIN]);
  await add(memberId);
  await expect(page.locator("#no-members")).toBeHidden();
  await expect(page.locator("#new-member option")).toHaveText([ADMIN]);

  await open(secondId, SECOND);
  await add(memberId);
  // With everyone in the group there is nobody left to add.
  await add(adminId);
  await expect(members).toHaveCount(2);
  await expect(form).toBeHidden();
  await page.locator(`#remove-member-${adminId}`).click();
  await expectStatus(page, GROUP_MESSAGES.member_removed);
  await expect(form).toBeVisible();

  await page.getByRole("link", { name: "Accounts" }).click();
  await page.locator(`#open-account-${memberId}`).click();
  await page.locator(`#rename-${memberId}`).click();
  const dialog = page.locator("#rename-dialog");
  await dialog.getByLabel("New name").fill(NEW_MEMBER);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expectStatus(page, CONSOLE_MESSAGES.renamed);

  await page.getByRole("link", { name: "Groups" }).click();
  for (const [id, name] of [
    [firstId, FIRST],
    [secondId, SECOND],
  ]) {
    await open(id, name);
    await expect(members).toHaveCount(1);
    await expect(members.locator(`#member-${memberId}`)).toHaveText(NEW_MEMBER);
  }

  const save = (name: string, value: unknown) =>
    writeFileSync(scratch(name), JSON.stringify(value), { mode: 0o600 });
  await context.storageState({ path: scratch("admin.json") });
  save("groups.json", {
    adminId,
    memberId,
    firstId,
    secondId,
    secrets: [ADMIN, MEMBER, NEW_MEMBER, FIRST, SECOND, bootstrap.code!, code].flatMap((value) => [
      value,
      value.replaceAll("-", ""),
    ]),
  });
  await context.close();
});
