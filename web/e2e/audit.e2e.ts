import { expect, test, type Browser, type Locator, type Page } from "@playwright/test";
import { AUDIT_MESSAGES, subjectNote } from "../src/views/audit";
import { AUDIT_LABELS } from "../src/views/audit-labels";
import {
  expectAbsentFromLog,
  expectStatus,
  launchChrome,
  logEvents,
  ORIGIN,
  SIGN_IN_CREDENTIAL,
} from "./support/browser";
import { ADMIN, createGroup, MEMBER, newPage, setUp, submitSignIn } from "./support/setup";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

/** The activation codes, read from what the enrollment page sends. */
function collectCodes(page: Page, codes: string[]) {
  page.on("request", (request) => {
    if (new URL(request.url()).pathname !== "/api/v1/enrollment/options") return;
    codes.push((request.postDataJSON() as { code: string }).code);
  });
}

test("an administrator reviews and filters events that a member cannot read", async () => {
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const codes: string[] = [];
  collectCodes(admin, codes);
  collectCodes(member, codes);
  const { clientSecret } = await setUp(admin, member);
  expect(codes.length).toBe(2);

  await member.goto(`${ORIGIN}/`);
  const signedIn = member.waitForResponse(`${ORIGIN}${SIGN_IN_CREDENTIAL}`);
  await submitSignIn(member, MEMBER);
  expect((await signedIn).status()).toBe(200);
  const refused = await member.goto(`${ORIGIN}/audit`);
  expect(refused?.status()).toBe(403);

  await admin.goto(`${ORIGIN}/console`);
  await admin.getByRole("link", { name: "Security events" }).click();
  const items = admin.locator("#events li");
  const item = (title: string, line: string) =>
    items
      .filter({ has: admin.locator("strong", { hasText: `${title}: Success` }) })
      .filter({ has: admin.getByText(line, { exact: true }) });
  await expect(item(AUDIT_LABELS.administrator_bootstrap, `User: ${ADMIN}`)).toHaveCount(1);
  await expect(item(AUDIT_LABELS.enrollment_complete, `User: ${MEMBER}`)).toHaveCount(1);
  await expect(item(AUDIT_LABELS.sign_in, `By: ${ADMIN}`)).not.toHaveCount(0);
  await expect(item(AUDIT_LABELS.account_create, `User: ${MEMBER}`)).toHaveCount(1);
  await expect(item(AUDIT_LABELS.group_member_add, `Group: test-readers`)).toHaveCount(1);
  await expect(item(AUDIT_LABELS.application_register, "Application: test-wiki")).toHaveCount(1);
  await expect(admin.locator("#older")).toBeHidden();

  const filter = admin.getByLabel("Operation");
  await expect(filter.locator("option")).toHaveText([
    "All events",
    ...Object.values(AUDIT_LABELS),
  ]);
  await filter.selectOption("group_create");
  await expect(items).toHaveCount(1);
  await expect(item(AUDIT_LABELS.group_create, "Group: test-readers")).toHaveCount(1);
  await filter.selectOption("passkey_remove");
  await expect(admin.getByRole("status")).toHaveText(AUDIT_MESSAGES.no_match);
  await expect(items).toHaveCount(0);

  // A group with the name of the application.
  await createGroup(admin, "test-wiki");
  await admin.goto(`${ORIGIN}/audit`);
  await expect(item(AUDIT_LABELS.group_create, "Group: test-wiki")).toHaveCount(1);
  const total = await items.count();

  const subject = admin.getByLabel("Person, group or application");
  await expect(subject).toBeEnabled();
  await expect(subject.locator("option")).toContainText(["All", `${ADMIN} (person)`]);

  /** By keyboard: the closed select finds an option by the text typed. */
  async function pick(select: Locator, label: string) {
    await select.focus();
    // The browser forgets what was typed after a second.
    await admin.waitForTimeout(1100);
    await select.pressSequentially(label);
    await expect(select.locator("option:checked")).toHaveText(label);
    await expect(select).toBeFocused();
  }
  /** Events are shown, and each of them has the line. */
  async function onlyWith(line: string | RegExp) {
    const has = admin.getByText(line, { exact: true });
    await expect(items.filter({ has })).not.toHaveCount(0);
    await expect(items.filter({ hasNot: has })).toHaveCount(0);
    await expect(admin.getByRole("status")).toContainText("shown");
  }

  // A person, as the one who acted and as the one affected.
  await pick(subject, `${MEMBER} (person)`);
  await onlyWith(new RegExp(`^(By|User): ${MEMBER}$`));
  await expect(item(AUDIT_LABELS.sign_in, `By: ${MEMBER}`)).not.toHaveCount(0);
  await expect(item(AUDIT_LABELS.account_create, `User: ${MEMBER}`)).toHaveCount(1);
  await pick(filter, AUDIT_LABELS.account_create);
  await expect(items).toHaveCount(1);
  await expect(item(AUDIT_LABELS.account_create, `User: ${MEMBER}`)).toHaveCount(1);
  await pick(filter, AUDIT_LABELS.sign_in);
  await onlyWith(`By: ${MEMBER}`);
  await pick(filter, "All events");

  await pick(subject, "test-readers (group)");
  await onlyWith("Group: test-readers");
  await pick(filter, AUDIT_LABELS.group_member_add);
  await expect(items).toHaveCount(1);
  await onlyWith("Group: test-readers");
  await pick(filter, "All events");

  await pick(subject, "test-wiki (application)");
  await onlyWith("Application: test-wiki");
  await expect(item(AUDIT_LABELS.group_create, "Group: test-wiki")).toHaveCount(0);
  await pick(filter, AUDIT_LABELS.application_register);
  await expect(items).toHaveCount(1);
  await onlyWith("Application: test-wiki");
  await pick(filter, "All events");

  await pick(subject, "test-wiki (group)");
  await onlyWith("Group: test-wiki");
  await expect(items).toHaveCount(1);

  await pick(subject, "All");
  await expect(items).toHaveCount(total);

  // The groups do not answer: events and the other two kinds are there all the same.
  let release = () => {};
  const gate = new Promise<void>((resolve) => (release = resolve));
  await admin.route(`${ORIGIN}/api/v1/groups`, async (route) => {
    await gate;
    await route.fulfill({ status: 503, json: { error: "unavailable" } });
  });
  await admin.reload();
  await expect(items).toHaveCount(total);
  await expect(subject).toBeDisabled();
  release();
  await expect(admin.locator("#subject-note")).toHaveText(subjectNote({ people: [], applications: [] }));
  await expect(subject.locator("optgroup")).toHaveCount(2);
  await expect(subject).toBeEnabled();
  await expect(items).toHaveCount(total);
  await admin.unroute(`${ORIGIN}/api/v1/groups`);

  // The longest name stays inside the page, narrow and wide.
  const long = "t".repeat(64);
  await createGroup(admin, long);
  await admin.goto(`${ORIGIN}/audit`);
  await subject.selectOption({ label: `${long} (group)` });
  await expect(items).toHaveCount(1);
  for (const width of [360, 1280]) {
    await admin.setViewportSize({ width, height: 780 });
    // A text that does not wrap overflows its own box, not the box of another element.
    const spilling = await admin
      .locator(".filters, .filters .field, #events li, .parties span")
      .evaluateAll((nodes) =>
        nodes
          .filter((node) => node.scrollWidth > node.clientWidth + 1 || node.getBoundingClientRect().right >
            document.querySelector("main")!.getBoundingClientRect().right)
          .map((node) => `${node.tagName}.${node.className}`),
      );
    expect(spilling, `at ${width}px`).toEqual([]);
  }
  await admin.reload();

  // Positive control first: an empty log would pass the leak scan.
  expect(logEvents().filter((e) => e.event === "http_request").length).toBeGreaterThan(0);
  const session = (await admin.context().cookies()).map((cookie) => cookie.value);
  expect(session.length).toBeGreaterThan(0);
  expectAbsentFromLog([
    ADMIN,
    MEMBER,
    clientSecret,
    ...session,
    ...codes.flatMap((code) => [code, code.replaceAll("-", "")]),
  ]);

  // Two synthetic pages: the setup is too short to fill a real one.
  const served = (id: number) => ({
    id,
    occurred_at: "2030-01-02T03:04:05.000000Z",
    operation: "sign_in",
    outcome: "success",
    reason: null,
    actor_kind: "operator",
    actor_id: null,
    actor_username: null,
    target_account_id: null,
    target_username: null,
    group_id: null,
    group_name: null,
    group_deleted: false,
    application_id: null,
    application_name: null,
    application_deleted: false,
    passkey_id: null,
    session_id: null,
    theme_id: null,
    theme_name: null,
    theme_deleted: false,
  });
  await admin.route(`${ORIGIN}/api/v1/audit-events**`, (route) => {
    const older = new URL(route.request().url()).searchParams.has("before");
    return route.fulfill({
      json: older
        ? { events: [served(2), served(1)], next_before: null }
        : { events: [served(3)], next_before: 3 },
    });
  });
  await admin.reload();
  await expect(items).toHaveCount(1);
  await admin.getByRole("button", { name: "Load older events" }).press("Enter");
  await expectStatus(admin, "2 older events added.");
  await expect(items).toHaveCount(3);
  await expect(admin.locator("#older")).toBeHidden();
});
