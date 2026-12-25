import { expect, test, type Browser, type Page } from "@playwright/test";
import { AUDIT_MESSAGES } from "../src/views/audit";
import { AUDIT_LABELS } from "../src/views/audit-labels";
import {
  expectAbsentFromLog,
  expectStatus,
  launchChrome,
  logEvents,
  ORIGIN,
  SIGN_IN_CREDENTIAL,
} from "./support/browser";
import { ADMIN, MEMBER, newPage, setUp, submitSignIn } from "./support/setup";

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
  await expect(admin.getByRole("status")).toHaveText(AUDIT_MESSAGES.empty);
  await expect(items).toHaveCount(0);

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
    application_id: null,
    application_name: null,
    passkey_id: null,
    session_id: null,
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
