import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Locator, type Page } from "@playwright/test";
import { APPLICATION_MESSAGES } from "../src/views/applications";
import { expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { CALLBACK } from "./support/client-site";
import { runKauth } from "./support/kauth-cli";
import {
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
const CALLBACKS = [
  "https://app-two.kauth.test/callback",
  "https://app-two.kauth.test:8443/alt?tenant=one",
].join("\n");
// The bare address of a site, and one with a path.
const SIGN_OUTS = [
  "https://app-two.kauth.test",
  "https://app-two.kauth.test/signed-out",
].join("\n");
const LONG = `test-${"a".repeat(59)}`;
const LONG_CALLBACKS = Array.from(
  { length: 10 },
  (_, index) => `https://app-two.kauth.test/${"callback".repeat(20)}/${index}`,
).join("\n");

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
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

/** Holds the answer of each renewal after the server has sent it. */
async function holdRenewals(page: Page) {
  const held: string[] = [];
  const cdp = await page.context().newCDPSession(page);
  cdp.on("Fetch.requestPaused", ({ requestId }) => held.push(requestId));
  await cdp.send("Fetch.enable", {
    patterns: [{ urlPattern: `${ORIGIN}/api/v1/applications/*/secret`, requestStage: "Response" }],
  });
  return {
    async next() {
      await expect.poll(() => held.length).toBeGreaterThan(0);
      return held.shift()!;
    },
    lose: (requestId: string) =>
      cdp.send("Fetch.failRequest", { requestId, errorReason: "BlockedByClient" }),
    release: (requestId: string) => cdp.send("Fetch.continueRequest", { requestId }),
    stop: () => cdp.detach(),
  };
}

test("edits applications and renews their client secret by keyboard", async () => {
  const page = await newPage(browser);
  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(page, ADMIN, bootstrap.code!);
  await page.goto(`${ORIGIN}/`);
  await submitSignIn(page, ADMIN);
  await page.waitForURL(`${ORIGIN}/console`);
  const adminId = await listedId(page, "#accounts", "account-", ADMIN);
  const groupId = await createGroup(page, "test-readers");
  const wiki = await registerApplication(page, WIKI, CALLBACK, groupId);
  const photos = await registerApplication(page, PHOTOS, CALLBACK, groupId);

  let renewals = 0;
  page.on("request", (request) => {
    if (request.method() === "POST" && request.url().endsWith("/secret")) renewals += 1;
  });

  const editOpen = page.locator("#edit-open");
  const editDialog = page.locator("#edit-dialog");
  const newName = editDialog.getByLabel("New name");
  const newCallbacks = editDialog.getByLabel("New callbacks");
  const newSignOuts = editDialog.getByLabel("New addresses after sign-out");
  const cancelEdit = editDialog.getByRole("button", { name: "Cancel" });
  const save = editDialog.getByRole("button", { name: "Save" });
  const renewOpen = page.locator("#renew-open");
  const renewDialog = page.locator("#renew-dialog");
  const cancelRenew = renewDialog.getByRole("button", { name: "Cancel" });
  const renew = renewDialog.getByRole("button", { name: "Renew secret" });
  const secret = page.locator("#registered-client-secret");
  const callbacks = page.locator("#callbacks li");
  const signOuts = page.locator("#sign-out-addresses li");

  // The preview of the first application resets the edit form, so it is waited for.
  const open = async (id: string, name: string) => {
    await page.locator(`#allowed-groups-${id}`).click();
    await expect(page.locator("#allowed-application")).toHaveText(name);
    await expect(page.locator("#allowed-title")).toBeFocused();
  };
  const visit = async (id: string, name: string) => {
    await page.goto(`${ORIGIN}/applications`);
    await open(id, name);
  };
  const press = async (from: Locator, key: string, to: Locator) => {
    await from.press(key);
    await expect(to).toBeFocused();
  };
  const openEdit = async () => {
    await editOpen.focus();
    await press(editOpen, "Enter", newName);
  };
  const expectSaved = async (name: string, saved: string) => {
    await expect(newName).toHaveValue(name);
    await expect(newCallbacks).toHaveValue(saved);
  };

  // Edit both, by keyboard, and still there after a reload.
  await visit(wiki.clientId, WIKI);
  await expect(editOpen).toHaveAccessibleName(`Edit ${WIKI}`);
  await expect(renewOpen).toHaveAccessibleName(`Renew Client secret ${WIKI}`);
  await openEdit();
  await expect(page.getByRole("dialog", { name: `Edit ${WIKI}` })).toBeVisible();
  await expectSaved(WIKI, CALLBACK);
  await expect(newCallbacks).toHaveAccessibleDescription(/up to 60 seconds\./);
  await newName.fill(RENAMED.toUpperCase());
  await press(newName, "Tab", newCallbacks);
  await newCallbacks.fill(CALLBACKS);
  await press(newCallbacks, "Tab", newSignOuts);
  await newSignOuts.fill(SIGN_OUTS);
  await press(newSignOuts, "Tab", cancelEdit);
  await press(cancelEdit, "Tab", save);
  await save.press("Enter");
  await expectStatus(page, APPLICATION_MESSAGES.edited);
  await expect(editDialog).toBeHidden();
  await expect(page.locator("#allowed-application")).toHaveText(RENAMED);
  await expect(callbacks).toHaveText(CALLBACKS.split("\n"));
  await expect(signOuts).toHaveText(SIGN_OUTS.split("\n"));
  await visit(wiki.clientId, RENAMED);
  await expect(callbacks).toHaveText(CALLBACKS.split("\n"));
  await expect(signOuts).toHaveText(SIGN_OUTS.split("\n"));
  await openEdit();
  await expectSaved(RENAMED, CALLBACKS);
  await expect(newSignOuts).toHaveValue(SIGN_OUTS);
  await newName.press("Enter");
  await expectStatus(page, APPLICATION_MESSAGES.edited);

  // A taken name keeps what was typed; Cancel and Escape restore the saved values.
  await openEdit();
  await newName.fill(PHOTOS);
  await newCallbacks.fill(CALLBACK);
  await newName.press("Enter");
  await expectStatus(page, APPLICATION_MESSAGES.application_name_taken);
  await openEdit();
  await expectSaved(PHOTOS, CALLBACK);
  await cancelEdit.focus();
  await press(cancelEdit, "Enter", editOpen);
  await openEdit();
  await expectSaved(RENAMED, CALLBACKS);
  await newName.fill("test-abandoned");
  await newCallbacks.fill(CALLBACK);
  await press(newName, "Escape", editOpen);
  await expect(editDialog).toBeHidden();
  await openEdit();
  await expectSaved(RENAMED, CALLBACKS);
  await press(newName, "Escape", editOpen);

  // Renew: Cancel is first; nothing is sent until it is confirmed.
  const openRenew = async () => {
    await renewOpen.focus();
    await press(renewOpen, "Enter", cancelRenew);
  };
  await openRenew();
  const asked = page.getByRole("dialog", { name: `Renew the client secret of ${RENAMED}?` });
  await expect(asked).toHaveAccessibleDescription(/stops working at once/);
  await press(cancelRenew, "Tab", renew);
  await press(renew, "Shift+Tab", cancelRenew);
  await press(cancelRenew, "Escape", renewOpen);
  await openRenew();
  await press(cancelRenew, "Enter", renewOpen);
  expect(renewals).toBe(0);

  const submitRenewal = async () => {
    await openRenew();
    await press(cancelRenew, "Tab", renew);
    await renew.press("Enter");
    await expect(renewDialog).toBeHidden();
  };
  // Compared only as booleans, so that a failure prints no value.
  await submitRenewal();
  await expectStatus(page, APPLICATION_MESSAGES.secret_renewed);
  const renewed = (await secret.textContent()) ?? "";
  expect(/^[0-9a-f]{64}$/.test(renewed), "a 64 hex secret is shown").toBe(true);
  expect(renewed !== wiki.clientSecret, "the secret changed").toBe(true);
  expect(renewals).toBe(1);
  await visit(wiki.clientId, RENAMED);
  await expect(page.locator("#registration")).toBeHidden();
  expect((await page.content()).includes(renewed), "the secret is gone").toBe(false);

  // An answer lost after the server sent it: the old secret may be dead.
  const renewalsHeld = await holdRenewals(page);
  await submitRenewal();
  await renewalsHeld.lose(await renewalsHeld.next());
  await expectStatus(page, APPLICATION_MESSAGES.secret_unknown);
  await expect(page.locator("#registration")).toBeHidden();

  // Hidden while renewing, then restored from the cache.
  await submitRenewal();
  const late = await renewalsHeld.next();
  const transition = (type: "pagehide" | "pageshow") =>
    page.evaluate((type) => {
      window.dispatchEvent(new PageTransitionEvent(type, { persisted: true }));
    }, type);
  await transition("pagehide");
  await renewalsHeld.release(late);
  await transition("pageshow");
  await expectStatus(page, APPLICATION_MESSAGES.secret_unknown);
  await expect(page.locator("#registration")).toBeHidden();
  await renewalsHeld.stop();
  expect(renewals).toBe(3);

  // The longest name and addresses on a narrow screen.
  await visit(photos.clientId, PHOTOS);
  await openEdit();
  await newName.fill(LONG);
  await newCallbacks.fill(LONG_CALLBACKS);
  await newName.press("Enter");
  await expectStatus(page, APPLICATION_MESSAGES.edited);
  await page.setViewportSize({ width: 360, height: 780 });
  await visit(photos.clientId, LONG);
  const title = page.locator("#allowed-title");
  for (const element of [title, editOpen, renewOpen]) await expectInside(element);
  for (const element of await callbacks.all()) await expectInside(element);
  await editOpen.click();
  await expectInside(editDialog.getByRole("heading"), editDialog);
  await save.scrollIntoViewIfNeeded();
  await expect(save).toBeInViewport();
  await cancelEdit.click();
  await renewOpen.click();
  await expectInside(renewDialog.getByRole("heading"), renewDialog);
  await expectInside(renew, renewDialog);
  await cancelRenew.click();
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
    "no sideways scroll",
  ).toBeLessThanOrEqual(360);

  writeFileSync(
    scratch("application-edit.json"),
    JSON.stringify({ adminId, wikiId: wiki.clientId, photosId: photos.clientId }),
    { mode: 0o600 },
  );
  await page.context().close();
});
