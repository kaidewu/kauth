import { expect, type Browser, type Page } from "@playwright/test";
import { APPLICATION_MESSAGES } from "../../src/views/applications";
import { CONSOLE_MESSAGES } from "../../src/views/console";
import { STATUS_MESSAGES } from "../../src/views/enrollment";
import { GROUP_MESSAGES } from "../../src/views/groups";
import { expectStatus, ORIGIN } from "./browser";
import { CALLBACK } from "./client-site";
import { runKauth } from "./kauth-cli";
import { addVirtualAuthenticator } from "./virtual-authenticator";

export const ADMIN = "test-operator";
export const MEMBER = "test-member";
const GROUP = "test-readers";

export async function newPage(browser: Browser) {
  const context = await browser.newContext();
  const page = await context.newPage();
  await addVirtualAuthenticator(page, { hasResidentKey: false });
  return page;
}

export async function enroll(page: Page, username: string, code: string) {
  await page.goto(`${ORIGIN}/enroll`);
  await page.getByLabel("Username").fill(username);
  const field = page.getByLabel("One-time code");
  await expect(field).toBeEnabled();
  // Rethrown without Playwright's call log, which would print the code.
  await field.fill(code).catch(() => {
    throw new Error("could not fill the code");
  });
  await field.press("Enter");
  await expectStatus(page, STATUS_MESSAGES.registered);
}

export async function submitSignIn(page: Page, username: string) {
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Username").press("Enter");
}

/** The administrator sets up a group with the member in it, allowed on the client. */
export async function setUp(admin: Page, member: Page, signOutAddresses: string[] = []) {
  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(admin, ADMIN, bootstrap.code!);
  await admin.goto(`${ORIGIN}/`);
  await submitSignIn(admin, ADMIN);
  await admin.waitForURL(`${ORIGIN}/console`);

  await admin.getByRole("button", { name: "New user" }).click();
  await admin.getByLabel("Username").fill(MEMBER);
  await admin.getByRole("button", { name: "Create user" }).click();
  await expectStatus(admin, CONSOLE_MESSAGES.created);
  await enroll(member, MEMBER, (await admin.locator("#activation-code").textContent()) ?? "");
  const memberId = await listedId(admin, "#accounts", "account-", MEMBER);

  const groupId = await createGroup(admin, GROUP);
  await addMember(admin, groupId, memberId);

  const application = await registerApplication(
    admin,
    "test-wiki",
    CALLBACK,
    groupId,
    signOutAddresses,
  );
  return { memberId, groupId, ...application };
}

export async function listedId(admin: Page, list: string, prefix: string, name: string) {
  const label = admin.locator(`${list} strong`).getByText(name, { exact: true });
  return (await label.getAttribute("id"))!.replace(prefix, "");
}

export async function createGroup(admin: Page, name: string) {
  await admin.goto(`${ORIGIN}/groups`);
  await admin.getByRole("button", { name: "New group" }).click();
  await admin.getByLabel("Name", { exact: true }).fill(name);
  await admin.getByRole("button", { name: "Create group" }).click();
  await expectStatus(admin, GROUP_MESSAGES.created);
  return listedId(admin, "#groups", "group-", name);
}

/** Registers an application and allows the group on it. */
export async function registerApplication(
  admin: Page,
  name: string,
  callback: string,
  groupId: string,
  signOutAddresses: string[] = [],
) {
  await admin.goto(`${ORIGIN}/applications`);
  await admin.getByRole("button", { name: "New application" }).click();
  await admin.getByLabel("Name", { exact: true }).fill(name);
  await admin.getByLabel("Callback addresses").fill(callback);
  await admin.getByLabel("Sign-out addresses").fill(signOutAddresses.join("\n"));
  await admin.getByRole("button", { name: "Register application" }).click();
  await expectStatus(admin, APPLICATION_MESSAGES.registered);
  const clientId = (await admin.locator("#registered-client-id").textContent()) ?? "";
  const clientSecret = (await admin.locator("#registered-client-secret").textContent()) ?? "";
  await admin.locator(`#allowed-groups-${clientId}`).click();
  await admin.getByLabel("Group", { exact: true }).selectOption(groupId);
  await admin.getByRole("button", { name: "Allow group" }).click();
  await expectStatus(admin, APPLICATION_MESSAGES.group_allowed);
  return { clientId, clientSecret };
}

export async function removeMember(admin: Page, groupId: string, memberId: string) {
  await openMembers(admin, groupId);
  await admin.locator(`#remove-member-${memberId}`).click();
  await expectStatus(admin, GROUP_MESSAGES.member_removed);
}

export async function openMembers(admin: Page, groupId: string) {
  await admin.goto(`${ORIGIN}/groups`);
  await admin.locator(`#members-group-${groupId}`).click();
}

export async function addMember(admin: Page, groupId: string, memberId: string) {
  await openMembers(admin, groupId);
  await admin.getByLabel("User", { exact: true }).selectOption(memberId);
  await admin.getByRole("button", { name: "Add member" }).click();
  await expectStatus(admin, GROUP_MESSAGES.member_added);
}
