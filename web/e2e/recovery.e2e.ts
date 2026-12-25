import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import {
  expectAbsentFromLog,
  expectStatus,
  forcedSignIn,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-operator";
const MEMBER = "test-member";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

/** Every value that must never reach the logs. */
const secrets: string[] = [ADMIN, MEMBER];

const secretCode = (code: string) => secrets.push(code, code.replaceAll("-", ""));

const pending: Promise<void>[] = [];

// Read from the responses, because the short-lived cookies are cleared before the flow ends.
function keepCookies(page: Page) {
  page.on("response", (answer) => {
    pending.push(
      answer.allHeaders().then((headers) => {
        const cookies = headers["set-cookie"] ?? "";
        for (const [, value] of cookies.matchAll(/__Host-kauth_\w+=([0-9a-f]{64})/g)) {
          secrets.push(value!);
        }
      }),
    );
  });
}

async function newPerson() {
  const context = await browser.newContext();
  const page = await context.newPage();
  keepCookies(page);
  const authenticator = await addVirtualAuthenticator(page, { hasResidentKey: false });
  return { context, page, authenticator };
}

// A failed fill is rethrown without Playwright's call log, which would print the code.
async function submitCode(page: Page, username: string, code: string, outcome: string) {
  await page.goto(`${ORIGIN}/enroll`);
  await page.getByLabel("Username").fill(username);
  const field = page.getByLabel("One-time code");
  await expect(field).toBeEnabled();
  await field.fill(code).catch(() => {
    throw new Error("could not fill the code");
  });
  await field.press("Enter");
  await expectStatus(page, outcome);
}

const enroll = (page: Page, username: string, code: string) =>
  submitCode(page, username, code, STATUS_MESSAGES.registered);

async function signIn(person: Awaited<ReturnType<typeof newPerson>>, username: string) {
  const { page } = person;
  await page.goto(`${ORIGIN}/`);
  await page.getByLabel("Username").fill(username);
  await page.getByLabel("Username").press("Enter");
  await expect(page.locator("#signed-in-user")).toHaveText(username);
}

const sessionStatus = (page: Page) =>
  page.evaluate(async () => (await fetch("/api/v1/session")).status);

/** A second browser holding a copy of the only passkey, which signs in before recovery. */
async function keepOldPasskey(
  owner: Awaited<ReturnType<typeof newPerson>>,
  username: string,
) {
  // Never assert on the exported object: a failure would print its private key.
  const [credential] = await owner.authenticator.credentials();
  const id = Buffer.from(credential!.credentialId, "base64").toString("base64url");
  secrets.push(id, credential!.credentialId);
  const holder = await newPerson();
  await holder.authenticator.importCredential(credential!);
  await holder.page.goto(`${ORIGIN}/`);
  expect(await forcedSignIn(holder.page, username, id), "positive control").toBe(200);

  return async () => {
    // A leftover session cookie would redirect away from the sign-in page.
    await holder.context.clearCookies();
    await holder.page.goto(`${ORIGIN}/`);
    expect(await forcedSignIn(holder.page, username, id), "old passkey").toBe(403);
    await Promise.all(pending);
    await holder.context.close();
  };
}

async function accountId(page: Page, username: string) {
  const name = page.locator("#accounts strong").getByText(username, { exact: true });
  return (await name.getAttribute("id"))!.replace("account-", "");
}

/** One character changed within the code alphabet, so that it spends an attempt. */
const wrong = (code: string) => code.slice(0, -1) + (code.endsWith("0") ? "1" : "0");

test("recovers a member from the console and the administrator from the Pod", async () => {
  const admin = await newPerson();
  const member = await newPerson();
  const screen = admin.page;
  const readCode = async () => {
    const code = (await screen.locator("#activation-code").textContent()) ?? "";
    expect(code.length > 0, "a code is shown").toBe(true);
    secretCode(code);
    return code;
  };

  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  secretCode(bootstrap.code!);
  await enroll(screen, ADMIN, bootstrap.code!);
  await signIn(admin, ADMIN);
  await screen.getByRole("button", { name: "New user" }).click();
  await screen.getByLabel("Username").fill(MEMBER);
  await screen.getByRole("button", { name: "Create user" }).click();
  await expectStatus(screen, CONSOLE_MESSAGES.created);
  await enroll(member.page, MEMBER, await readCode());
  await signIn(member, MEMBER);

  const oldAdminPasskey = await keepOldPasskey(admin, ADMIN);
  const oldMemberPasskey = await keepOldPasskey(member, MEMBER);

  await screen.reload();
  await expect(screen.locator("#signed-in-user")).toHaveText(ADMIN);
  const adminId = await accountId(screen, ADMIN);
  const memberId = await accountId(screen, MEMBER);
  writeFileSync(scratch("account-ids.json"), JSON.stringify([adminId, memberId]));

  // Console path.
  expect(await sessionStatus(member.page)).toBe(200);
  await screen.locator(`#open-account-${memberId}`).click();
  await screen.locator(`#recover-${memberId}`).click();
  const dialog = screen.locator("#recover-dialog");
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  await dialog.getByRole("button", { name: "Recover account" }).click();
  await expectStatus(screen, CONSOLE_MESSAGES.recovered);
  const memberCode = await readCode();
  expect(await sessionStatus(member.page)).toBe(401);

  await member.authenticator.replace();
  secretCode(wrong(memberCode));
  await submitCode(member.page, MEMBER, wrong(memberCode), STATUS_MESSAGES.rejected);
  await enroll(member.page, MEMBER, memberCode);
  expect(await sessionStatus(member.page), "enrollment does not sign in").toBe(401);
  await signIn(member, MEMBER);
  expect(await sessionStatus(member.page)).toBe(200);
  await oldMemberPasskey();

  // Operator path.
  await screen.reload();
  await screen.locator(`#open-account-${memberId}`).click();
  await expect(screen.locator(`#recover-${memberId}`)).toBeVisible();
  await screen.locator(`#open-account-${adminId}`).click();
  await expect(screen.locator(`#rename-${adminId}`)).toBeVisible();
  await expect(screen.locator(`#recover-${adminId}`)).toHaveCount(0);
  const recovery = runKauth("recover-admin");
  expect(recovery.status).toBe(0);
  secretCode(recovery.code!);
  expect(recovery.stderr).toContain("administrator_recovered");
  expect(await sessionStatus(screen)).toBe(401);
  expect(runKauth("bootstrap-admin", ADMIN).status, "bootstrap while pending").toBe(3);

  await admin.authenticator.replace();
  await enroll(screen, ADMIN, recovery.code!);
  expect(await sessionStatus(screen), "enrollment does not sign in").toBe(401);
  await admin.context.clearCookies();
  await signIn(admin, ADMIN);
  await screen.waitForURL(`${ORIGIN}/console`);
  expect(runKauth("bootstrap-admin", ADMIN).status, "bootstrap after enrollment").toBe(3);
  await oldAdminPasskey();

  const count = (event: string) => logEvents().filter((e) => e.event === event).length;
  // Positive controls first: an empty log would pass the leak scan.
  await expect.poll(() => count("sign_in_completed")).toBe(6);
  expect(count("account_recovered")).toBe(1);
  await expect
    .poll(
      () =>
        logEvents().filter(
          (e) => e.event === "sign_in_denied" && e.reason === "passkey_invalid",
        ).length,
    )
    .toBe(2);
  const leakedToOperator = secrets.flatMap((secret, index) =>
    recovery.stderr.includes(secret) ? [index] : [],
  );
  expect(leakedToOperator, "indexes of secrets found on stderr").toEqual([]);
  await Promise.all(pending);
  // Names, codes and credential ids make 16; six sign-ins set at least two cookies each.
  expect(secrets.length).toBeGreaterThanOrEqual(28);
  expectAbsentFromLog(secrets);
  for (const person of [admin, member]) await person.context.close();
});
