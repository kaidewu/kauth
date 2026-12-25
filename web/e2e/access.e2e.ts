import { writeFileSync } from "node:fs";
import { expect, test, type Browser } from "@playwright/test";
import { APPLICATION_MESSAGES } from "../src/views/applications";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { GROUP_MESSAGES } from "../src/views/groups";
import { expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-operator";
const MEMBER = "test-member";
const FIRST = "test-readers";
const SECOND = "test-writers";
const WIKI = { name: "test-wiki", callback: "https://app-one.kauth.test/callback" };
const PHOTOS = { name: "test-photos", callback: "https://app-two.kauth.test/callback" };

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

test("allows groups on two applications and keeps the shown secret", async () => {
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
  const id = async (list: string, prefix: string, name: string) => {
    const label = page.locator(`${list} strong`).getByText(name, { exact: true });
    return (await label.getAttribute("id"))!.replace(prefix, "");
  };
  const memberId = await id("#accounts", "account-", MEMBER);
  const adminId = await id("#accounts", "account-", ADMIN);

  await page.getByRole("link", { name: "Groups" }).click();
  const createGroup = async (name: string) => {
    await page.getByRole("button", { name: "New group" }).click();
    await page.getByLabel("Name", { exact: true }).fill(name);
    await page.getByRole("button", { name: "Create group" }).click();
    await expectStatus(page, GROUP_MESSAGES.created);
    return id("#groups", "group-", name);
  };
  const firstId = await createGroup(FIRST);
  const secondId = await createGroup(SECOND);
  for (const [groupId, name] of [
    [firstId, FIRST],
    [secondId, SECOND],
  ]) {
    await page.locator(`#members-group-${groupId}`).click();
    await expect(page.locator("#members-title")).toHaveText(`Members of ${name}`);
    await page.getByLabel("User", { exact: true }).selectOption(memberId);
    await page.getByRole("button", { name: "Add member" }).click();
    await expect(page.locator(`#members #member-${memberId}`)).toHaveText(MEMBER);
  }
  await page.getByRole("link", { name: "Applications" }).click();

  const register = async ({ name, callback }: typeof WIKI) => {
    await page.getByRole("button", { name: "New application" }).click();
    await page.getByLabel("Name", { exact: true }).fill(name);
    await page.getByLabel("Callback addresses").fill(callback);
    await page.getByRole("button", { name: "Register application" }).click();
    await expect(page.locator("#registered-name")).toHaveText(name);
    await expectStatus(page, APPLICATION_MESSAGES.registered);
    const clientId = (await page.locator("#registered-client-id").textContent()) ?? "";
    const secret = (await page.locator("#registered-client-secret").textContent()) ?? "";
    expect(/^[0-9a-f]{64}$/.test(secret), "a 64 hex secret is shown").toBe(true);
    return { id: clientId, secret };
  };
  const title = page.locator("#allowed-title");
  const allowed = page.locator("#allowed strong");
  const options = page.locator("#new-allowed option");
  const form = page.locator("#allow-group");
  const open = async (clientId: string, name: string) => {
    await page.locator(`#allowed-groups-${clientId}`).click();
    await expect(title).toHaveText(`Allowed groups of ${name}`);
    await expect(title).toBeFocused();
  };
  const allow = async (groupId: string) => {
    await page.getByLabel("Group", { exact: true }).selectOption(groupId);
    await page.getByRole("button", { name: "Allow group" }).click();
    await expectStatus(page, APPLICATION_MESSAGES.group_allowed);
  };
  // Compared as a boolean: a failed text assertion would print the secret.
  const stillShown = async (secret: string) =>
    (await page.locator("#registered-client-secret").textContent()) === secret;

  const wiki = await register(WIKI);
  await open(wiki.id, WIKI.name);
  await expect(page.locator("#no-allowed")).toBeVisible();
  await expect(page.locator("#no-candidates")).toBeHidden();
  await expect(options).toHaveText([FIRST, SECOND]);
  await allow(firstId);
  await expect(allowed).toHaveText([FIRST]);
  await expect(page.locator("#no-allowed")).toBeHidden();
  await expect(options).toHaveText([SECOND]);
  await allow(secondId);
  await expect(allowed).toHaveText([FIRST, SECOND]);
  await expect(form).toBeHidden();
  await expect(page.locator("#no-candidates")).toBeVisible();
  expect(await stillShown(wiki.secret), "the secret stays").toBe(true);

  const photos = await register(PHOTOS);
  await open(photos.id, PHOTOS.name);
  await allow(secondId);
  await expect(allowed).toHaveText([SECOND]);
  await expect(form).toBeVisible();
  expect(await stillShown(photos.secret), "the secret stays").toBe(true);

  await page.reload();
  await expect(page.locator("#registration")).toBeHidden();
  await open(wiki.id, WIKI.name);
  await expect(allowed).toHaveText([FIRST, SECOND]);
  await open(photos.id, PHOTOS.name);
  await expect(allowed).toHaveText([SECOND]);
  await expect(options).toHaveText([FIRST]);

  await context.storageState({ path: scratch("admin.json") });
  const secrets = [
    ADMIN,
    MEMBER,
    FIRST,
    SECOND,
    WIKI.name,
    PHOTOS.name,
    WIKI.callback,
    PHOTOS.callback,
    wiki.secret,
    photos.secret,
    ...[bootstrap.code!, code].flatMap((value) => [value, value.replaceAll("-", "")]),
  ];
  const ids = { adminId, memberId, firstId, secondId, wikiId: wiki.id, photosId: photos.id };
  writeFileSync(scratch("access.json"), JSON.stringify({ ...ids, secrets }), { mode: 0o600 });
  await context.close();
});
