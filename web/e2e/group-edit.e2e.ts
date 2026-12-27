import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Locator, type Page } from "@playwright/test";
import { AUDIT_LABELS } from "../src/views/audit-labels";
import { APPLICATION_MESSAGES } from "../src/views/applications";
import { GROUP_MESSAGES } from "../src/views/groups";
import { expectStatus, launchChrome, ORIGIN, scratch } from "./support/browser";
import { CALLBACK } from "./support/client-site";
import { runKauth } from "./support/kauth-cli";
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

const FIRST = "test-readers";
const RENAMED = "test-auditors";
const USED = "test-writers";
const TEMPORARY = "test-temporary";
const HOLDER = "test-holders";
const LONG = `test-${"g".repeat(59)}`;
const LONG_APPLICATION = `test-${"a".repeat(59)}`;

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

function watchDeletes(page: Page) {
  const deleted: string[] = [];
  page.on("request", (request) => {
    const match = /\/api\/v1\/groups\/([^/]+)$/.exec(new URL(request.url()).pathname);
    if (request.method() === "DELETE" && match) deleted.push(match[1]);
  });
  return deleted;
}

test("renames groups and deletes those that no application allows", async () => {
  const page = await newPage(browser);
  const bootstrap = runKauth("bootstrap-admin", ADMIN);
  expect(bootstrap.status).toBe(0);
  await enroll(page, ADMIN, bootstrap.code!);
  await page.goto(`${ORIGIN}/`);
  await submitSignIn(page, ADMIN);
  await page.waitForURL(`${ORIGIN}/console`);
  const adminId = await listedId(page, "#accounts", "account-", ADMIN);

  const renamedId = await createGroup(page, FIRST);
  const usedId = await createGroup(page, USED);
  const temporaryId = await createGroup(page, TEMPORARY);
  const holderId = await createGroup(page, HOLDER);
  await addMember(page, renamedId, adminId);
  const wiki = await registerApplication(page, "test-wiki", CALLBACK, holderId);

  const deletes = watchDeletes(page);
  await page.goto(`${ORIGIN}/groups`);
  const title = page.locator("#members-title");
  const open = async (id: string, name: string) => {
    await page.locator(`#members-group-${id}`).click();
    await expect(title).toHaveText(`Members of ${name}`);
    await expect(title).toBeFocused();
  };
  const renameButton = page.locator("#rename-open");
  const deleteButton = page.locator("#delete-open");
  const renameDialog = page.locator("#rename-dialog");
  const newName = renameDialog.getByLabel("New name");
  const cancelRename = renameDialog.getByRole("button", { name: "Cancel" });
  const dialog = page.locator("#delete-dialog");
  const typed = page.locator("#delete-typed");
  const submit = page.locator("#delete-submit");

  // Rename: the warning, the prefill on every open, then the new name everywhere.
  await open(renamedId, FIRST);
  await renameButton.click();
  await expect(page.locator("#rename-note")).toContainText(
    "Applications that read groups get the new name with the next ID token.",
  );
  await expect(newName).toHaveValue(FIRST);
  await newName.fill("test-abandoned");
  await cancelRename.click();
  await renameButton.click();
  await expect(newName).toHaveValue(FIRST);
  await cancelRename.click();
  await open(usedId, USED);
  await renameButton.click();
  await expect(newName).toHaveValue(USED);
  await cancelRename.click();
  await open(renamedId, FIRST);
  await renameButton.click();
  await newName.fill(RENAMED.toUpperCase());
  await newName.press("Enter");
  await expectStatus(page, GROUP_MESSAGES.renamed);
  await expect(title).toHaveText(`Members of ${RENAMED}`);
  await expect(page.locator(`#group-${renamedId}`)).toHaveText(RENAMED);

  // Delete: only the exact current name enables it, and nothing survives a reopen.
  const expectGuarded = async () => {
    await expect(typed).toHaveValue("");
    await expect(typed).toBeFocused();
    await expect(submit).toBeDisabled();
    await typed.press("Enter");
    await expect(dialog).toBeVisible();
  };
  await deleteButton.focus();
  await deleteButton.press("Enter");
  await expect(dialog.getByRole("heading")).toHaveText(`Delete ${RENAMED}?`);
  await expect(page.locator("#delete-note")).toHaveText(
    "It has 1 member. Their account stays. This cannot be undone.",
  );
  await expect(page.locator("#delete-expected")).toHaveText(RENAMED);
  await expectGuarded();
  for (const wrong of [FIRST, RENAMED.toUpperCase(), `${RENAMED} `, RENAMED.slice(0, -1)]) {
    await typed.fill(wrong);
    await expect(submit).toBeDisabled();
    await typed.press("Enter");
    await expect(dialog).toBeVisible();
  }
  await typed.fill(RENAMED);
  await expect(submit).toBeEnabled();
  await typed.press("x");
  await expect(submit).toBeDisabled();
  await typed.fill(RENAMED);
  await page.locator("#delete-cancel").click();
  await expect(dialog).toBeHidden();
  await expect(deleteButton).toBeFocused();
  await deleteButton.click();
  await expectGuarded();
  await typed.fill(RENAMED);
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(deleteButton).toBeFocused();
  await open(usedId, USED);
  await deleteButton.click();
  await expectGuarded();
  await typed.fill(RENAMED);
  await expect(submit).toBeDisabled();
  await page.keyboard.press("Escape");

  // Without the applications no Delete is offered.
  const applications = `${ORIGIN}/api/v1/groups/*/applications`;
  await page.route(applications, (route) => route.abort());
  await open(temporaryId, TEMPORARY);
  await expect(page.locator("#in-use")).toHaveText(
    "The applications that allow this group could not be read, so it cannot be deleted now.",
  );
  await expect(deleteButton).toBeHidden();
  await page.unroute(applications);
  await open(temporaryId, TEMPORARY);
  await expect(deleteButton).toBeVisible();
  await expect(page.locator("#in-use")).toBeHidden();
  expect(deletes).toEqual([]);

  // Two deletes in one visit, by keyboard and by click.
  await open(renamedId, RENAMED);
  await deleteButton.click();
  await typed.fill(RENAMED);
  await typed.press("Enter");
  await expectStatus(page, GROUP_MESSAGES.deleted);
  await expect(page.locator("#member-panel")).toBeHidden();
  await expect(page.locator(`#group-${renamedId}`)).toHaveCount(0);
  await open(temporaryId, TEMPORARY);
  await deleteButton.click();
  await typed.fill(TEMPORARY);
  await submit.click();
  await expectStatus(page, GROUP_MESSAGES.deleted);
  await expect(page.locator(`#group-${temporaryId}`)).toHaveCount(0);
  expect(deletes).toEqual([renamedId, temporaryId]);

  // Allowed from another page after the panel was read: refused, then named.
  await open(usedId, USED);
  await expect(deleteButton).toBeVisible();
  const other = await page.context().newPage();
  await other.goto(`${ORIGIN}/applications`);
  await other.locator(`#allowed-groups-${wiki.clientId}`).click();
  await other.getByLabel("Group", { exact: true }).selectOption(usedId);
  await other.getByRole("button", { name: "Allow group" }).click();
  await expectStatus(other, APPLICATION_MESSAGES.group_allowed);
  await other.close();
  await page.bringToFront();
  await deleteButton.click();
  await typed.fill(USED);
  await submit.click();
  await expectStatus(page, GROUP_MESSAGES.group_in_use);
  await expect(page.locator("#in-use")).toHaveText(
    "Allowed by test-wiki. Remove the group from it to delete it.",
  );
  await expect(deleteButton).toBeHidden();
  expect(deletes).toEqual([renamedId, temporaryId, usedId]);
  // The kept name stays marked after another group takes it.
  const items = page.locator("#events li");
  const filtered = async (operation: "group_create" | "group_delete" | "group_rename") => {
    await page.goto(`${ORIGIN}/audit`);
    await page.getByLabel("Operation").selectOption(operation);
    await expect(items.first()).toContainText(AUDIT_LABELS[operation]);
  };
  const line = (text: string) => items.getByText(`Group: ${text}`, { exact: true });
  await filtered("group_delete");
  await expect(items).toHaveCount(3);
  await expect(line(`${RENAMED} (deleted)`)).toHaveCount(1);
  await expect(line(`${TEMPORARY} (deleted)`)).toHaveCount(1);
  await expect(line(USED)).toHaveCount(1);
  const reusedId = await createGroup(page, RENAMED);
  await filtered("group_create");
  await expect(line(`${RENAMED} (deleted)`)).toHaveCount(1);
  await expect(line(RENAMED)).toHaveCount(1);
  await filtered("group_rename");
  await expect(line(`${RENAMED} (deleted)`)).toHaveCount(1);

  // The longest names on a narrow screen.
  const longId = await createGroup(page, LONG);
  await page.setViewportSize({ width: 360, height: 780 });
  await open(longId, LONG);
  for (const element of [title, renameButton, deleteButton]) await expectInside(element);
  await deleteButton.click();
  for (const part of ["#delete-title", "label[for=delete-typed]", "#delete-submit"]) {
    await expectInside(dialog.locator(part), dialog);
  }
  await page.keyboard.press("Escape");
  await renameButton.click();
  await expectInside(renameDialog.getByRole("heading"), renameDialog);
  await cancelRename.click();
  await registerApplication(page, LONG_APPLICATION, CALLBACK, longId);
  await page.goto(`${ORIGIN}/groups`);
  await open(longId, LONG);
  await expect(page.locator("#in-use")).toContainText(LONG_APPLICATION);
  await expectInside(page.locator("#in-use"));
  await expectInside(page.locator("#reach"));

  writeFileSync(
    scratch("group-edit.json"),
    JSON.stringify({ adminId, renamedId, usedId, temporaryId, holderId, reusedId, longId }),
    { mode: 0o600 },
  );
  await page.context().close();
});
