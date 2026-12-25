import { writeFileSync } from "node:fs";
import { expect, test, type Browser } from "@playwright/test";
import { APPLICATION_MESSAGES } from "../src/views/applications";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const ADMIN = "test-operator";
const WIKI = { name: "test-wiki", callbacks: ["https://app-one.kauth.test/callback"] };
// Not in alphabetical order, so that the kept order is visible.
const PHOTOS = {
  name: "test-photos",
  callbacks: [
    "https://app-two.kauth.test/callback",
    "https://app-two.kauth.test:8443/alt?tenant=one",
  ],
};

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

test("registers two applications and shows each secret once", async () => {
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

  await page.getByRole("link", { name: "Applications" }).click();
  await expect(page.locator("#no-applications")).toBeVisible();

  const register = async ({ name, callbacks }: typeof WIKI) => {
    await page.getByRole("button", { name: "New application" }).click();
    await page.getByLabel("Name", { exact: true }).fill(name);
    await page.getByLabel("Callback addresses").fill(callbacks.join("\n"));
    await page.getByRole("button", { name: "Register application" }).click();
    // The status message repeats, so the new name is what shows that this answer arrived.
    await expect(page.locator("#registered-name")).toHaveText(name);
    await expectStatus(page, APPLICATION_MESSAGES.registered);
    await expect(page.locator("#allowed-application")).toHaveText(name);
    await expect(page.locator("#issuer")).toHaveText(ORIGIN);
    const id = (await page.locator("#registered-client-id").textContent()) ?? "";
    const secret = (await page.locator("#registered-client-secret").textContent()) ?? "";
    expect(/^[0-9a-f]{64}$/.test(secret), "a 64 hex secret is shown").toBe(true);
    return { id, name, callbacks, secret };
  };
  const wiki = await register(WIKI);
  const photos = await register(PHOTOS);
  expect(wiki.id !== photos.id, "distinct ids").toBe(true);
  expect(wiki.secret !== photos.secret, "distinct secrets").toBe(true);

  await page.reload();
  await expect(page.locator("#applications li")).toHaveCount(2);
  await expect(page.locator("#registration")).toBeHidden();
  const html = await page.content();
  expect([wiki, photos].some(({ secret }) => html.includes(secret))).toBe(false);

  await context.storageState({ path: scratch("admin.json") });
  const values = [ADMIN, bootstrap.code!, bootstrap.code!.replaceAll("-", "")];
  for (const { name, callbacks, secret } of [wiki, photos]) {
    values.push(name, secret, ...callbacks);
  }
  writeFileSync(
    scratch("applications.json"),
    JSON.stringify({ wiki, photos, secrets: values }),
    { mode: 0o600 },
  );
  await context.close();
});
