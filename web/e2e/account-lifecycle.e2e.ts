import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES, EMAIL_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";
import { expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-operator";
const NEW_ADMIN = "test-keeper";
const MEMBER = "test-member";
const NEW_MEMBER = "test-person";
const ACCOUNTS = "/api/v1/accounts";
const ADMIN_EMAIL = "keeper@example.test";
const MEMBER_EMAIL = "person@example.test";
const CHANGED_EMAIL = "changed@example.test";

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

async function signIn(page: Page, username: string) {
  await page.goto(`${ORIGIN}/`);
  await submit(page, username);
}

async function signInMember(page: Page, username: string) {
  await submit(page, username);
  await expect(page.locator("#signed-in-user")).toHaveText(username);
}

const session = (page: Page) =>
  page.evaluate(async () => {
    const response = await fetch("/api/v1/session");
    const body = response.ok ? await response.json() : {};
    return { status: response.status, username: body.username as string | undefined };
  });

async function accountId(page: Page, username: string) {
  const name = page.locator("#accounts strong").getByText(username, { exact: true });
  return (await name.getAttribute("id"))!.replace("account-", "");
}

test("renames and disables accounts while their sessions are open", async () => {
  const admin = await newPerson();
  const a = await newPerson();
  const screen = admin.page;

  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(screen, ADMIN, bootstrap.code!);
  await signIn(screen, ADMIN);
  await screen.waitForURL(`${ORIGIN}/console`);

  const mutations: string[] = [];
  screen.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith(ACCOUNTS) && request.method() !== "GET") {
      mutations.push(`${request.method()} ${pathname}`);
    }
  });

  await screen.getByRole("button", { name: "New user" }).click();
  await screen.getByLabel("Username").fill(MEMBER);
  await screen.getByRole("button", { name: "Create user" }).click();
  await expectStatus(screen, CONSOLE_MESSAGES.created);
  const code = (await screen.locator("#activation-code").textContent()) ?? "";
  expect(code.length > 0, "a code is shown").toBe(true);
  const adminId = await accountId(screen, ADMIN);
  const memberId = await accountId(screen, MEMBER);

  await enroll(a.page, MEMBER, code);
  await a.page.goto(`${ORIGIN}/`);
  await signInMember(a.page, MEMBER);
  const bContext = await browser.newContext({ storageState: await a.context.storageState() });
  const bPage = await bContext.newPage();
  await bPage.goto(`${ORIGIN}/`);
  // Without clearing, the new sign-in would end the session that B holds.
  await a.context.clearCookies();
  await a.page.goto(`${ORIGIN}/`);
  await signInMember(a.page, MEMBER);
  for (const page of [a.page, bPage]) {
    expect(await session(page)).toEqual({ status: 200, username: MEMBER });
  }

  const row = (id: string) => screen.locator(`#accounts li:has(#account-${id})`);
  const renameDialog = screen.locator("#rename-dialog");
  const newName = renameDialog.getByLabel("New name");
  const openRename = async (id: string, username: string) => {
    await screen.locator(`#open-account-${id}`).click();
    await screen.locator(`#rename-${id}`).click();
    await expect(renameDialog).toBeVisible();
    await expect(newName).toHaveValue(username);
  };
  const rename = async (id: string, from: string, to: string) => {
    await openRename(id, from);
    await newName.fill(to);
    await renameDialog.getByRole("button", { name: "Save" }).click();
    await expectStatus(screen, CONSOLE_MESSAGES.renamed);
    await expect(row(id).locator("strong")).toHaveText(to);
  };

  mutations.length = 0;
  await openRename(memberId, MEMBER);
  await newName.fill(NEW_MEMBER);
  await screen.keyboard.press("Escape");
  await expect(renameDialog).toBeHidden();
  await openRename(memberId, MEMBER);
  await newName.fill(NEW_MEMBER);
  await renameDialog.getByRole("button", { name: "Cancel" }).click();
  await expect(renameDialog).toBeHidden();
  expect(mutations).toEqual([]);

  await rename(memberId, MEMBER, NEW_MEMBER);
  for (const page of [a.page, bPage]) {
    expect(await session(page)).toEqual({ status: 200, username: NEW_MEMBER });
  }

  await a.page.getByRole("button", { name: "Sign out" }).click();
  await submit(a.page, MEMBER);
  await expectStatus(a.page, SIGN_IN_MESSAGES.rejected);
  await signInMember(a.page, NEW_MEMBER);

  await rename(adminId, ADMIN, NEW_ADMIN);
  await expect(screen.locator("#signed-in-user")).toHaveText(NEW_ADMIN);
  await expect(screen.locator(`#rename-${adminId}`)).toBeVisible();
  await expect(screen.locator(`#disable-${adminId}`)).toHaveCount(0);

  const emailDialog = screen.locator("#email-dialog");
  const email = emailDialog.getByRole("textbox", { name: "Email" });
  const emailMessage = emailDialog.locator("#email-message");
  const removal = emailDialog.getByRole("button", { name: "Remove email" });
  const recordEmail = screen.locator("#record-email");
  // By keyboard only. A disabled button cannot take focus, so each press waits for it.
  const openEmail = async (id: string) => {
    for (const button of [`#open-account-${id}`, `#edit-email-${id}`]) {
      await expect(screen.locator(button)).toBeEnabled();
      await screen.locator(button).press("Enter");
    }
    await expect(email).toBeFocused();
    await expect(emailMessage).toBeEmpty();
    await expect(email).not.toHaveAttribute("aria-invalid");
  };
  const saveEmail = async (address: string) => {
    await email.fill(address);
    await email.press("Enter");
  };
  const saved = async (id: string, shown: string, done: string) => {
    await expectStatus(screen, done);
    await expect(emailDialog).toBeHidden();
    await expect(recordEmail).toHaveText(shown);
    await expect(row(id).locator(".email")).toHaveText(shown);
  };
  const { email_set, email_removed } = CONSOLE_MESSAGES;
  await expect(row(memberId).locator(".email")).toHaveText("No email");
  await openEmail(adminId);
  await expect(removal).toBeHidden();
  await saveEmail(ADMIN_EMAIL);
  await saved(adminId, ADMIN_EMAIL, email_set);

  await openEmail(memberId);
  await expect(recordEmail).toHaveText("No email");
  await expect(removal).toBeHidden();
  for (const [address, refusal] of [
    ["a@b", EMAIL_MESSAGES.invalid_request],
    [ADMIN_EMAIL.toUpperCase(), EMAIL_MESSAGES.email_taken],
  ]) {
    await saveEmail(address);
    await expect(emailMessage).toHaveText(refusal);
    await expect(email).toHaveAttribute("aria-invalid", "true");
    await expect(email).toBeFocused();
    await expect(email).toHaveValue(address);
  }
  await saveEmail(MEMBER_EMAIL.toUpperCase());
  await saved(memberId, MEMBER_EMAIL, email_set);
  await openEmail(memberId);
  await expect(email).toHaveValue(MEMBER_EMAIL);
  await saveEmail(CHANGED_EMAIL);
  await saved(memberId, CHANGED_EMAIL, email_set);
  await openEmail(memberId);
  await removal.press("Enter");
  await saved(memberId, "No email", email_removed);

  const changeRole = async(action: string, dialogId: string, confirm: string, done: string) => {
    await screen.locator(`#open-account-${memberId}`).click();
    await screen.locator(`#${action}-${memberId}`).click();
    const dialog = screen.locator(dialogId);
    await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
    await dialog.getByRole("button", { name: confirm }).click();
    await expectStatus(screen, done);
  };
  const role = screen.locator("#record-role");
  const { role_granted, role_removed } = CONSOLE_MESSAGES;
  await changeRole("make-admin", "#grant-dialog", "Make administrator", role_granted);
  await expect(role).toBeVisible();
  await bPage.goto(`${ORIGIN}/console`);
  await expect(bPage.locator(`#account-${adminId}`)).toHaveText(NEW_ADMIN);
  await bPage.locator(`#open-account-${adminId}`).click();
  await bPage.locator(`#disable-${adminId}`).click();
  await bPage.locator("#disable-dialog").getByRole("button", { name: "Disable account" }).click();
  await expectStatus(bPage, CONSOLE_MESSAGES.initial_administrator_protected);
  await changeRole("remove-admin", "#revoke-dialog", "Remove administrator", role_removed);
  await expect(role).toBeHidden();
  expect((await bPage.goto(`${ORIGIN}/console`))!.status()).toBe(403);
  await bPage.goto(`${ORIGIN}/`);

  await a.context.storageState({ path: scratch("member-a.json") });
  await bContext.storageState({ path: scratch("member-b.json") });
  await admin.context.storageState({ path: scratch("admin.json") });
  const disableDialog = screen.locator("#disable-dialog");
  const cancel = disableDialog.getByRole("button", { name: "Cancel" });
  const openDisable = async () => {
    await screen.locator(`#open-account-${memberId}`).click();
    await screen.locator(`#disable-${memberId}`).click();
    await expect(disableDialog).toBeVisible();
    await expect(cancel).toBeFocused();
  };
  await openDisable();
  await screen.keyboard.press("Escape");
  await expect(disableDialog).toBeHidden();
  await openDisable();
  await cancel.click();
  await expect(disableDialog).toBeHidden();
  await expect(row(memberId)).toContainText(`${NEW_MEMBER} active`);
  for (const page of [a.page, bPage]) {
    expect(await session(page)).toEqual({ status: 200, username: NEW_MEMBER });
  }

  await openDisable();
  await disableDialog.getByRole("button", { name: "Disable account" }).click();
  await expectStatus(screen, CONSOLE_MESSAGES.disabled);
  await expect(row(memberId)).toContainText(`${NEW_MEMBER} disabled`);
  expect(mutations).toEqual([
    `PATCH ${ACCOUNTS}/${memberId}`,
    `PATCH ${ACCOUNTS}/${adminId}`,
    `PUT ${ACCOUNTS}/${adminId}/email`,
    // Malformed, taken, set and changed.
    ...Array<string>(4).fill(`PUT ${ACCOUNTS}/${memberId}/email`),
    `DELETE ${ACCOUNTS}/${memberId}/email`,
    `PUT ${ACCOUNTS}/${memberId}/administrator`,
    `DELETE ${ACCOUNTS}/${memberId}/administrator`,
    `POST ${ACCOUNTS}/${memberId}/disable`,
  ]);
  for (const page of [a.page, bPage]) {
    expect((await session(page)).status).toBe(401);
  }
  await signIn(a.page, NEW_MEMBER);
  await expectStatus(a.page, SIGN_IN_MESSAGES.rejected);

  await screen.reload();
  await expect(screen.locator("#signed-in-user")).toHaveText(NEW_ADMIN);
  await expect(row(memberId)).toContainText(`${NEW_MEMBER} disabled`);
  const credentials = await admin.authenticator.credentials();
  expect(credentials.length).toBe(1);
  const save = (name: string, value: unknown) =>
    writeFileSync(scratch(name), JSON.stringify(value), { mode: 0o600 });
  save("credential.json", credentials[0]);
  save("lifecycle.json", {
    adminId,
    memberId,
    secrets: [ADMIN, NEW_ADMIN, MEMBER, NEW_MEMBER, bootstrap.code!, code]
      .flatMap((value) => [value, value.replaceAll("-", "")])
      .concat(
        [ADMIN_EMAIL, MEMBER_EMAIL, CHANGED_EMAIL].flatMap((value) => [value, value.toUpperCase()]),
      ),
  });

  await a.context.close();
  await bContext.close();
  await admin.context.close();
});
