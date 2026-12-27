import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Locator } from "@playwright/test";
import { APPLICATION_MESSAGES, DELETE_NOTE } from "../src/views/applications";
import { AUDIT_LABELS } from "../src/views/audit-labels";
import { env, expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { CALLBACK, CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { runKauth } from "./support/kauth-cli";
import { discoverIssuer } from "./support/oidc-client";
import {
  addMember,
  ADMIN,
  createGroup,
  enroll,
  listedId,
  newPage,
  registerApplication,
  submitSignIn,
} from "./support/setup";

const WIKI = "test-wiki";
const RENAMED = "test-notes";
const PHOTOS = "test-photos";
const LONG = `test-${"a".repeat(59)}`;

let browser: Browser;
let close: () => Promise<void>;
let site: Awaited<ReturnType<typeof startClientSite>>;

test.beforeAll(async () => {
  site = await startClientSite(env("KAUTH_E2E_DIR"));
  ({ browser, close } = await launchChrome([site]));
});

test.afterAll(async () => {
  await close?.();
  await site?.close();
});

/** The text, not only the box, ends inside the container. */
async function expectInside(element: Locator, container?: Locator) {
  const text = await element.evaluate((node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    const { left, right } = range.getBoundingClientRect();
    const box = node.getBoundingClientRect();
    return { left: Math.min(left, box.left), right: Math.max(right, box.right) };
  });
  const outer = container
    ? (await container.boundingBox())!
    : { x: 0, width: element.page().viewportSize()!.width };
  expect(text.left).toBeGreaterThanOrEqual(outer.x);
  expect(text.right).toBeLessThanOrEqual(outer.x + outer.width + 0.5);
}

test("deletes applications and keeps their last name in the events", async () => {
  const page = await newPage(browser);
  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(page, ADMIN, bootstrap.code!);
  await page.goto(`${ORIGIN}/`);
  await submitSignIn(page, ADMIN);
  await page.waitForURL(`${ORIGIN}/console`);
  const adminId = await listedId(page, "#accounts", "account-", ADMIN);
  const groupId = await createGroup(page, "test-readers");
  await addMember(page, groupId, adminId);
  const wiki = await registerApplication(page, WIKI, CALLBACK, groupId);

  const deletes: string[] = [];
  page.on("request", (request) => {
    const match = /\/api\/v1\/applications\/([^/]+)$/.exec(new URL(request.url()).pathname);
    if (request.method() === "DELETE" && match) deletes.push(match[1]!);
  });

  const title = page.locator("#allowed-title");
  const open = async (id: string, name: string) => {
    await page.goto(`${ORIGIN}/applications`);
    await page.locator(`#allowed-groups-${id}`).click();
    await expect(page.locator("#allowed-application")).toHaveText(name);
    await expect(title).toBeFocused();
  };
  const deleteButton = page.locator("#delete-open");
  const dialog = page.locator("#delete-dialog");
  const typed = page.locator("#delete-typed");
  const submit = page.locator("#delete-submit");
  const panel = page.locator("#group-panel");
  const secretBox = page.locator("#registration");
  const signInAtClient = async () => {
    await page.goto(`${CLIENT_ORIGIN}/`);
    await page.getByRole("link", { name: "Sign in", exact: true }).click();
  };

  // A signed-in person enters the application before it is deleted.
  const discovered = await discoverIssuer(wiki.clientId);
  site.use(discovered.config);
  await signInAtClient();
  await expect(page.getByRole("heading", { name: "Back at the client" })).toBeVisible();
  expect(site.callbacks.length).toBe(1);

  // After an edit only the new name confirms.
  await open(wiki.clientId, WIKI);
  await page.locator("#edit-open").click();
  await page.getByLabel("New name").fill(RENAMED);
  await page.getByLabel("New name").press("Enter");
  await expectStatus(page, APPLICATION_MESSAGES.edited);
  await expect(page.locator("#allowed-application")).toHaveText(RENAMED);
  await expect(deleteButton).toHaveAccessibleName(`Delete ${RENAMED}`);

  const expectGuarded = async () => {
    await expect(typed).toHaveValue("");
    await expect(typed).toBeFocused();
    await expect(submit).toBeDisabled();
    await typed.press("Enter");
    await expect(dialog).toBeVisible();
  };
  await deleteButton.focus();
  await deleteButton.press("Enter");
  await expect(page.getByRole("dialog", { name: `Delete ${RENAMED}?` })).toBeVisible();
  await expect(page.locator("#delete-note")).toHaveText(DELETE_NOTE);
  await expectGuarded();
  for (const wrong of [WIKI, RENAMED.toUpperCase(), `${RENAMED} `, RENAMED.slice(0, -1)]) {
    await typed.fill(wrong);
    await expect(submit).toBeDisabled();
    await typed.press("Enter");
    await expect(dialog).toBeVisible();
  }
  await typed.fill(RENAMED);
  await expect(submit).toBeEnabled();
  await page.locator("#delete-cancel").click();
  await expect(dialog).toBeHidden();
  await expect(deleteButton).toBeFocused();
  await deleteButton.click();
  await expectGuarded();
  await typed.fill(RENAMED);
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await deleteButton.click();
  await expectGuarded();
  expect(deletes).toEqual([]);

  await typed.fill(RENAMED);
  await typed.press("Enter");
  await expectStatus(page, APPLICATION_MESSAGES.deleted);
  await expect(panel).toBeHidden();
  await expect(page.locator(`#allowed-groups-${wiki.clientId}`)).toHaveCount(0);
  expect(deletes).toEqual([wiki.clientId]);

  // The same person, still signed in, now gets the untrusted page and no redirect.
  const refused = page.waitForResponse(
    (response) => new URL(response.url()).pathname === "/oidc/authorize",
  );
  await signInAtClient();
  expect((await refused).status()).toBe(400);
  await expect(page.getByRole("heading", { name: "Invalid sign-in request" })).toBeVisible();
  expect(site.callbacks.length).toBe(1);
  expect(site.others).toEqual([]);

  // Delete right after registering, by click: the dead secret goes.
  const photos = await registerApplication(page, PHOTOS, CALLBACK, groupId);
  await expect(secretBox).toBeVisible();
  await deleteButton.click();
  await typed.fill(PHOTOS);
  await submit.click();
  await expectStatus(page, APPLICATION_MESSAGES.deleted);
  await expect(secretBox).toBeHidden();
  expect(
    (await page.content()).includes(photos.clientSecret),
    "the secret is gone from the page",
  ).toBe(false);
  expect(deletes).toEqual([wiki.clientId, photos.clientId]);

  // The last name stays marked, also after another application takes it.
  const items = page.locator("#events li");
  const filtered = async (operation: "application_register" | "application_delete") => {
    await page.goto(`${ORIGIN}/audit`);
    await page.getByLabel("Operation").selectOption(operation);
    await expect(items.first()).toContainText(AUDIT_LABELS[operation]);
  };
  const line = (text: string) => items.getByText(`Application: ${text}`, { exact: true });
  await filtered("application_delete");
  await expect(items).toHaveCount(2);
  await expect(line(`${RENAMED} (deleted)`)).toHaveCount(1);
  await expect(line(`${PHOTOS} (deleted)`)).toHaveCount(1);
  const reused = await registerApplication(page, RENAMED, CALLBACK, groupId);
  await filtered("application_register");
  await expect(items).toHaveCount(3);
  await expect(line(`${RENAMED} (deleted)`)).toHaveCount(1);
  await expect(line(RENAMED)).toHaveCount(1);
  await expect(line(`${PHOTOS} (deleted)`)).toHaveCount(1);

  // The longest name on a narrow screen.
  const long = await registerApplication(page, LONG, CALLBACK, groupId);
  await page.setViewportSize({ width: 360, height: 780 });
  await open(long.clientId, LONG);
  for (const element of [title, page.locator("#edit-open"), deleteButton]) {
    await expectInside(element);
  }
  await deleteButton.click();
  for (const part of ["#delete-title", "label[for=delete-typed]", "#delete-submit"]) {
    await expectInside(dialog.locator(part), dialog);
  }
  await typed.fill(LONG);
  await submit.scrollIntoViewIfNeeded();
  await expect(submit).toBeInViewport();
  await page.keyboard.press("Escape");
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
    "no sideways scroll",
  ).toBeLessThanOrEqual(360);

  writeFileSync(
    scratch("application-delete.json"),
    JSON.stringify({
      adminId,
      wikiId: wiki.clientId,
      photosId: photos.clientId,
      reusedId: reused.clientId,
      longId: long.clientId,
    }),
    { mode: 0o600 },
  );
  await discovered.close();
  await page.context().close();
});
