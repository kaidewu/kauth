import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Page } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { GROUP_MESSAGES } from "../src/views/groups";
import {
  env,
  expectAbsentFromLog,
  expectStatus,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { discoverIssuer } from "./support/oidc-client";
import { addMember, MEMBER, newPage, openMembers, setUp, submitSignIn } from "./support/setup";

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

/** A flow always starts with a click on the client's page: a `goto` would send `Strict` cookies. */
async function visit(page: Page, link = "Sign in") {
  await page.goto(`${CLIENT_ORIGIN}/`);
  await page.getByRole("link", { name: link, exact: true }).click();
}

/** Parameter names, and the state only as a boolean, so that a failure prints no value. */
async function expectCallback(count: number, names: string[]) {
  await expect.poll(() => site.callbacks.length).toBe(count);
  const query = site.callbacks[count - 1]!;
  expect([...query.keys()].sort()).toEqual(names);
  expect(query.get("state") === site.attempts.at(-1)!.state, "the original state").toBe(true);
  expect(query.get("iss")).toBe(ORIGIN);
  return query;
}

const CODE = ["code", "iss", "state"];
const error = async (count: number, expected: string) => {
  const query = await expectCallback(count, ["error", "iss", "state"]);
  expect(query.get("error")).toBe(expected);
};

test("authorizes a client on another site and denies without a loop", async () => {
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const { memberId, groupId, clientId } = await setUp(admin, member);
  const discovered = await discoverIssuer(clientId);
  site.use(discovered.config);

  let authorizeRequests = 0;
  let documents: [number, string][] = [];
  member.on("request", (request) => {
    if (new URL(request.url()).pathname === "/oidc/authorize") authorizeRequests += 1;
  });
  member.on("response", (response) => {
    const url = new URL(response.url());
    if (url.origin === ORIGIN && response.request().isNavigationRequest()) {
      documents.push([response.status(), url.pathname]);
    }
  });
  const heading = (name: string) => expect(member.getByRole("heading", { name })).toBeVisible();

  await visit(member);
  await heading("Sign in");
  await submitSignIn(member, MEMBER);
  await expectCallback(1, CODE);

  await heading("Back at the client");
  documents = [];
  await visit(member);
  await expectCallback(2, CODE);
  await heading("Back at the client");
  expect(documents).toEqual([[303, "/oidc/authorize"]]);

  documents = [];
  await visit(member, "Sign in with a wrong callback");
  await heading("Invalid sign-in request");
  expect(documents).toEqual([[400, "/oidc/authorize"]]);
  expect(site.others, "the client gets no request").toEqual([]);
  expect(site.callbacks.length).toBe(2);
  await visit(member, "Sign in without PKCE");
  await error(3, "invalid_request");

  await openMembers(admin, groupId);
  await admin.locator(`#remove-member-${memberId}`).click();
  await expectStatus(admin, GROUP_MESSAGES.member_removed);

  authorizeRequests = 0;
  documents = [];
  await visit(member);
  await heading("Access denied");
  // Long enough for a page that restarts sign-in by itself to have done so.
  await member.waitForTimeout(1_000);
  expect(documents).toEqual([[403, "/oidc/authorize"]]);
  expect(authorizeRequests).toBe(1);
  expect(site.callbacks.length).toBe(3);
  await member.getByRole("link", { name: "Return to the application" }).click();
  await error(4, "access_denied");

  await addMember(admin, groupId, memberId);
  await visit(member);
  await expectCallback(5, CODE);
  await heading("Back at the client");

  await admin.goto(`${ORIGIN}/console`);
  await admin.locator(`#open-account-${memberId}`).click();
  await admin.locator(`#disable-${memberId}`).click();
  await admin.locator("#disable-dialog").getByRole("button", { name: "Disable account" }).click();
  await expectStatus(admin, CONSOLE_MESSAGES.disabled);

  documents = [];
  await visit(member);
  await heading("Access denied");
  expect(documents).toEqual([[403, "/oidc/authorize"]]);
  expect(site.callbacks.length).toBe(5);

  // Positive control first: an empty log would pass the leak scan.
  await expect
    .poll(() => logEvents().filter((e) => e.event === "authorization_granted").length)
    .toBe(3);
  const codes = site.callbacks.flatMap((query) => query.get("code") ?? []);
  expect(codes.length).toBe(3);
  const secrets = [
    ...codes,
    ...site.attempts.flatMap(({ state, nonce, verifier }) => [state, nonce, verifier]),
  ];
  expectAbsentFromLog(secrets);
  writeFileSync(scratch("authorize.json"), JSON.stringify({ memberId, clientId }), { mode: 0o600 });
  await discovered.close();
});
