import { expect, test, type Browser, type Page } from "@playwright/test";
import { STATUS_MESSAGES } from "../src/views/enrollment";
import {
  expectAbsentFromLog,
  expectStatus,
  HOST,
  launchChrome,
  logEvents,
  ORIGIN,
} from "./support/browser";
import { runKauth } from "./support/kauth-cli";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const USERNAME = "test-admin-e2e";
const WRONG_CODE = "0000-0000-0000-0000";
const OPTIONS = "/api/v1/enrollment/options";
const CREDENTIAL = "/api/v1/enrollment/credential";

let browser: Browser;
let close: () => Promise<void>;

test.beforeAll(async () => {
  ({ browser, close } = await launchChrome());
});

test.afterAll(async () => {
  await close?.();
});

async function submit(page: Page, code: string) {
  await page.getByLabel("Username").fill(USERNAME);
  await page.getByLabel("One-time code").fill(code);
  await page.getByLabel("One-time code").press("Enter");
}

/** Collects every value that must never reach the logs. */
function watch(page: Page) {
  const seen = { secrets: [] as string[], consoleText: "", cookiesSet: 0, finishes: 0, origin: "" };
  page.on("console", (message) => (seen.consoleText += message.text()));
  page.on("request", (request) => {
    if (!request.url().endsWith(CREDENTIAL)) return;
    seen.finishes += 1;
    const { credential } = request.postDataJSON();
    seen.secrets.push(credential.id, credential.rawId);
    const clientData = Buffer.from(credential.response.clientDataJSON, "base64url");
    seen.origin = JSON.parse(clientData.toString()).origin;
  });
  page.on("response", async (response) => {
    if ((await response.allHeaders())["set-cookie"]) seen.cookiesSet += 1;
  });
  return seen;
}

async function beginResponse(page: Page, act: () => Promise<void>) {
  const pending = page.waitForResponse((response) => response.url().endsWith(OPTIONS));
  await act();
  return (await pending).json();
}

test("enrolls the administrator with user verification and grants no session", async () => {
  const bootstrap = runKauth("bootstrap-admin", USERNAME);
  expect(bootstrap.status).toBe(0);
  const first = bootstrap.code!;
  const reissue = runKauth("reissue-admin-code");
  expect(reissue.status).toBe(0);
  const code = reissue.code!;
  for (const issued of [first, code]) {
    for (const stderr of [bootstrap.stderr, reissue.stderr]) {
      expect(stderr.includes(issued) || stderr.includes(issued.replaceAll("-", ""))).toBe(false);
    }
  }

  const context = await browser.newContext();
  const page = await context.newPage();
  const seen = watch(page);
  const authenticator = await addVirtualAuthenticator(page);
  await page.goto(`${ORIGIN}/enroll`);

  await submit(page, WRONG_CODE);
  await expectStatus(page, STATUS_MESSAGES.rejected);

  await authenticator.setUserVerified(false);
  const cancelled = await beginResponse(page, () => submit(page, code));
  await expectStatus(page, STATUS_MESSAGES.cancelled);
  expect(seen.finishes, "the browser must refuse without user verification").toBe(0);
  await expect(page.getByLabel("One-time code")).toHaveValue(code);
  const { publicKey } = cancelled.options;
  expect(publicKey.rp.id).toBe(HOST);
  expect(publicKey.authenticatorSelection.userVerification).toBe("required");

  await authenticator.setUserVerified(true);
  await authenticator.setBadUserVerification(true);
  const refused = page.waitForResponse((response) => response.url().endsWith(CREDENTIAL));
  const unverified = await beginResponse(page, () => submit(page, code));
  expect((await refused).status()).toBe(403);
  await expectStatus(page, STATUS_MESSAGES.rejected);

  await authenticator.setBadUserVerification(false);
  const accepted = page.waitForResponse((response) => response.url().endsWith(CREDENTIAL));
  const verified = await beginResponse(page, () => submit(page, code));
  const finished = await accepted;
  expect(finished.status()).toBe(204);
  await expectStatus(page, STATUS_MESSAGES.registered);
  await expect(page.getByLabel("One-time code")).toHaveValue("");
  await expect(page.getByRole("button", { name: "Register passkey" })).toBeDisabled();
  expect(seen.origin).toBe(ORIGIN);

  expect(seen.cookiesSet).toBe(0);
  expect(await context.cookies()).toEqual([]);
  expect(await page.evaluate(() => localStorage.length + sessionStorage.length)).toBe(0);
  expect(page.url()).toBe(`${ORIGIN}/enroll`);
  for (const value of [USERNAME, code]) {
    expect((seen.consoleText + (await page.title())).includes(value)).toBe(false);
  }
  expect((await page.goto(`${ORIGIN}/admin`))?.status()).toBe(404);

  const ceremonies = [cancelled, unverified, verified];
  for (const { ceremony_id, options } of ceremonies) {
    seen.secrets.push(ceremony_id, options.publicKey.challenge);
  }
  await expectCleanLog([USERNAME, ...[first, code].flatMap(withPlain), ...seen.secrets]);
  expect(runKauth("reissue-admin-code").status).toBe(3);
  await context.close();
});

function withPlain(code: string): string[] {
  return [code, code.replaceAll("-", "")];
}

async function expectCleanLog(secrets: string[]) {
  // Positive controls first: an empty log would pass the leak scan.
  await expect.poll(() => logEvents().map((e) => e.event)).toContain("enrollment_completed");
  const denials = logEvents().filter((e) => e.event === "enrollment_denied");
  expect(denials.map((e) => e.reason)).toEqual(["wrong_code", "passkey_invalid"]);
  expect(denials[1].account_id).toMatch(/^[0-9a-f-]{36}$/);
  expectAbsentFromLog(secrets);
}

test("shows unavailable and lost responses, and keeps the form usable", async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  await addVirtualAuthenticator(page);
  await page.goto(`${ORIGIN}/enroll`);
  const button = page.getByRole("button", { name: "Register passkey" });

  await page.route(`**${OPTIONS}`, (route) =>
    route.fulfill({ status: 503, json: { error: "unavailable" } }),
  );
  await submit(page, WRONG_CODE);
  await expectStatus(page, STATUS_MESSAGES.unavailable);
  await expect(button).toBeEnabled();

  const publicKey = {
    rp: { id: HOST, name: "Kauth" },
    user: { id: "c3ludGhldGlj", name: USERNAME, displayName: USERNAME },
    challenge: "c3ludGhldGljLWNoYWxsZW5nZS0wMDAwMDAwMDAwMDA",
    pubKeyCredParams: [{ type: "public-key", alg: -7 }],
    authenticatorSelection: { userVerification: "required" },
  };
  await page.route(`**${OPTIONS}`, (route) =>
    route.fulfill({ json: { ceremony_id: crypto.randomUUID(), options: { publicKey } } }),
  );
  await page.route(`**${CREDENTIAL}`, (route) => route.abort());
  await submit(page, WRONG_CODE);
  await expectStatus(page, STATUS_MESSAGES.unknown_outcome);
  await expect(button).toBeEnabled();
  await context.close();
});

test("disables the form in a browser without the passkey JSON helpers", async () => {
  const context = await browser.newContext();
  await context.addInitScript(() => {
    Reflect.deleteProperty(PublicKeyCredential, "parseCreationOptionsFromJSON");
  });
  const page = await context.newPage();
  await page.goto(`${ORIGIN}/enroll`);
  await expectStatus(page, STATUS_MESSAGES.unsupported);
  await expect(page.getByLabel("Username")).toBeDisabled();
  await context.close();
});
