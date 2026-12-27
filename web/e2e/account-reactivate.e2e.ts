import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Locator, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES, reactivationText } from "../src/views/console";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import { env, expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { discoverIssuer } from "./support/oidc-client";
import {
  addMember,
  createGroup,
  enroll,
  listedId,
  MEMBER,
  newPage,
  setUp,
  submitSignIn,
} from "./support/setup";

const PENDING = "test-person";
const LONG = `test-${"a".repeat(59)}`;
const LONG_GROUP = `test-${"g".repeat(59)}`;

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
async function expectInside(element: Locator, container: Locator) {
  const text = await element.evaluate((node) => {
    const range = document.createRange();
    range.selectNodeContents(node);
    const { left, right } = range.getBoundingClientRect();
    const box = node.getBoundingClientRect();
    return { left: Math.min(left, box.left), right: Math.max(right, box.right) };
  });
  const outer = (await container.boundingBox())!;
  expect(text.left).toBeGreaterThanOrEqual(outer.x);
  expect(text.right).toBeLessThanOrEqual(outer.x + outer.width + 0.5);
}

/** A code is read from the page and never printed. */
const shownCode = async (admin: Page) =>
  (await admin.locator("#activation-code").textContent()) ?? "";

test("reactivates accounts, which get back what they had", async () => {
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const { memberId, groupId, clientId } = await setUp(admin, member);

  const discovered = await discoverIssuer(clientId);
  site.use(discovered.config);
  const enterApplication = async (entries: number) => {
    await member.goto(`${CLIENT_ORIGIN}/`);
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
    await submitSignIn(member, MEMBER);
    await expect(member.getByRole("heading", { name: "Back at the client" })).toBeVisible();
    expect(site.callbacks.length).toBe(entries);
  };
  await enterApplication(1);

  const sent: string[] = [];
  admin.on("request", (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith("/api/v1/accounts") && request.method() !== "GET") {
      sent.push(`${request.method()} ${pathname.split("/").slice(5).join("/")}`);
    }
  });

  await admin.goto(`${ORIGIN}/console`);
  const row = (id: string) => admin.locator(`#accounts li:has(#account-${id})`);
  const dialog = admin.locator("#reactivate-dialog");
  const found = admin.locator("#reactivate-found");
  const submit = admin.locator("#reactivate-submit");
  const cancel = dialog.getByRole("button", { name: "Cancel" });
  const opener = (id: string) => admin.locator(`#reactivate-${id}`);
  // A disabled button cannot take focus or a click, so each action waits for its button.
  const record = async (id: string, action: string) => {
    await expect(admin.locator(`#open-account-${id}`)).toBeEnabled();
    await admin.locator(`#open-account-${id}`).click();
    await expect(admin.locator(`#${action}-${id}`)).toBeEnabled();
    await admin.locator(`#${action}-${id}`).click();
  };
  const disable = async (id: string) => {
    await record(id, "disable");
    await expect(admin.locator("#disable-note")).toHaveText(
      "Its sign-ins stop and all its sessions end. You can reactivate it later.",
    );
    await admin.getByRole("button", { name: "Disable account" }).click();
    await expectStatus(admin, CONSOLE_MESSAGES.disabled);
    await expect(row(id)).toContainText("disabled");
  };
  const ready = (groups: string[], is_administrator = false) =>
    reactivationText({
      state: "ready",
      account: { id: "", username: "", email: null, status: "disabled", is_administrator },
      groups: groups.map((name) => ({ id: name, name })),
    });
  const reactivated = async (id: string, status: "active" | "pending") => {
    await expectStatus(admin, CONSOLE_MESSAGES.reactivated);
    await expect(dialog).toBeHidden();
    await expect(row(id).locator(".state")).toHaveText(status);
    await expect(opener(id)).toHaveCount(0);
  };

  await disable(memberId);
  await expect(opener(memberId)).toHaveAccessibleName(`Reactivate ${MEMBER}`);
  sent.length = 0;

  // When the groups cannot be read, nothing is offered.
  const groupsRoute = "**/api/v1/accounts/*/groups";
  await admin.route(groupsRoute, (route) => route.abort());
  await opener(memberId).click();
  await expect(found).toHaveText(reactivationText({ state: "unreadable" }));
  await expect(submit).toBeHidden();
  await admin.keyboard.press("Escape");
  await expect(opener(memberId)).toBeFocused();
  await admin.unroute(groupsRoute);

  // By keyboard: Cancel and Escape send nothing and give the focus back.
  const openByKeyboard = async () => {
    await opener(memberId).press("Enter");
    await expect(admin.getByRole("dialog", { name: `Reactivate ${MEMBER}?` })).toBeVisible();
    await expect(found).toHaveText(ready(["test-readers"]));
    await expect(cancel).toBeFocused();
  };
  await openByKeyboard();
  await admin.keyboard.press("Enter");
  await expect(dialog).toBeHidden();
  await expect(opener(memberId)).toBeFocused();
  await openByKeyboard();
  await admin.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(opener(memberId)).toBeFocused();
  expect(sent).toEqual([]);

  await openByKeyboard();
  await admin.keyboard.press("Tab");
  await expect(submit).toBeFocused();
  await admin.keyboard.press("Enter");
  await reactivated(memberId, "active");
  expect(sent).toEqual([`POST reactivate`]);

  // The old session stayed ended: the same passkey signs in again and enters.
  await enterApplication(2);

  // A pending account returns as pending, and its old code is dead.
  await admin.getByRole("button", { name: "New user" }).click();
  await admin.getByLabel("Username").fill(PENDING);
  await admin.getByRole("button", { name: "Create user" }).click();
  await expectStatus(admin, CONSOLE_MESSAGES.created);
  const oldCode = await shownCode(admin);
  const pendingId = await listedId(admin, "#accounts", "account-", PENDING);
  await disable(pendingId);
  await opener(pendingId).click();
  await expect(found).toHaveText(ready([]));
  await submit.click();
  await reactivated(pendingId, "pending");

  const person = await newPage(browser);
  await person.goto(`${ORIGIN}/enroll`);
  await person.getByLabel("Username").fill(PENDING);
  const field = person.getByLabel("One-time code");
  await expect(field).toBeEnabled();
  await field.fill(oldCode).catch(() => {
    throw new Error("could not fill the code");
  });
  await field.press("Enter");
  await expectStatus(person, STATUS_MESSAGES.rejected);
  await record(pendingId, "new-code");
  await expectStatus(admin, CONSOLE_MESSAGES.reissued);
  await enroll(person, PENDING, await shownCode(admin));

  // An administrator is announced as one.
  await record(memberId, "make-admin");
  await admin.locator("#grant-dialog").getByRole("button", { name: "Make administrator" }).click();
  await expectStatus(admin, CONSOLE_MESSAGES.role_granted);
  await disable(memberId);
  await opener(memberId).click();
  await expect(found).toHaveText(ready(["test-readers"], true));
  await submit.click();
  await reactivated(memberId, "active");
  await expect(admin.locator("#record-role")).toBeVisible();

  // The longest names on a narrow screen.
  await admin.getByRole("button", { name: "New user" }).click();
  await admin.getByLabel("Username").fill(LONG);
  await admin.getByRole("button", { name: "Create user" }).click();
  await expectStatus(admin, CONSOLE_MESSAGES.created);
  const longId = await listedId(admin, "#accounts", "account-", LONG);
  const longGroupId = await createGroup(admin, LONG_GROUP);
  await addMember(admin, longGroupId, longId);
  await admin.goto(`${ORIGIN}/console`);
  await disable(longId);
  await admin.setViewportSize({ width: 360, height: 780 });
  await opener(longId).click();
  await expect(found).toHaveText(ready([LONG_GROUP]));
  for (const part of ["#reactivate-title", "#reactivate-found", "#reactivate-submit"]) {
    await expectInside(dialog.locator(part), dialog);
  }
  await admin.keyboard.press("Escape");
  expect(
    await admin.evaluate(() => document.documentElement.scrollWidth),
    "no sideways scroll",
  ).toBeLessThanOrEqual(360);

  const adminId = await listedId(admin, "#accounts", "account-", "test-operator");
  writeFileSync(
    scratch("account-reactivate.json"),
    JSON.stringify({ adminId, memberId, pendingId, longId, groupId }),
    { mode: 0o600 },
  );
  await discovered.close();
  for (const page of [admin, member, person]) await page.context().close();
});
