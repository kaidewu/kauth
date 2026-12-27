import { readFileSync, writeFileSync } from "node:fs";
import { expect, test, type Browser, type Page, type Response } from "@playwright/test";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { env, expectStatus, launchChrome, logEvents, ORIGIN, scratch } from "./support/browser";
import { CLIENT_HOST, CLIENT_ORIGIN } from "./support/client-site";
import { MEMBER, newPage, setUp, submitSignIn } from "./support/setup";
import { type ExampleClient, startClientFront, startExampleClient } from "./support/web-client";

const NEW_MEMBER = "test-renamed";

let browser: Browser;
let kauthPort: number;
let close: () => Promise<void>;
let front: Awaited<ReturnType<typeof startClientFront>>;
let example: ExampleClient | undefined;

test.beforeAll(async () => {
  front = await startClientFront(env("KAUTH_E2E_DIR"));
  const chrome = await launchChrome([front]);
  ({ browser, close } = chrome);
  kauthPort = chrome.proxy.port;
});

test.afterAll(async () => {
  example?.close();
  await close?.();
  await front?.close();
});

/** Records everything the browser receives; nothing that it sends. */
async function recordReceived(page: Page) {
  const heads: Promise<string>[] = [];
  const bodies: string[] = [];
  const codes: string[] = [];
  const failures: string[] = [];
  const read = async (response: Response) =>
    `${response.url()}\n${JSON.stringify(await response.headersArray())}`;
  page.on("response", (response) => {
    const url = new URL(response.url());
    const code = url.searchParams.get("code");
    if (url.origin === CLIENT_ORIGIN && code) codes.push(code);
    heads.push(read(response));
  });

  // Each response waits until its body is read: a navigation would otherwise discard it.
  const cdp = await page.context().newCDPSession(page);
  cdp.on("Fetch.requestPaused", async ({ requestId, request, responseStatusCode = 0 }) => {
    // A redirect has no body to read.
    if (responseStatusCode < 300 || responseStatusCode >= 400) {
      try {
        const { body, base64Encoded } = await cdp.send("Fetch.getResponseBody", { requestId });
        bodies.push(base64Encoded ? Buffer.from(body, "base64").toString() : body);
      } catch {
        failures.push(new URL(request.url).pathname);
      }
    }
    await cdp.send("Fetch.continueRequest", { requestId });
  });
  await cdp.send("Fetch.enable", { patterns: [{ requestStage: "Response" }] });

  const received = async () => [...(await Promise.all(heads)), ...bodies];
  return { received, codes, failures };
}

/** A failure prints only the name of the cookie and its attributes, never its value. */
async function expectCookie(page: Page, name: string) {
  const cookies = await page.context().cookies(CLIENT_ORIGIN);
  const cookie = cookies.find((c) => c.name === name);
  expect(cookie !== undefined, name).toBe(true);
  const { secure, httpOnly, sameSite, path, domain } = cookie!;
  // A `Domain` attribute would show as a leading dot.
  expect({ secure, httpOnly, sameSite, path, domain }, name).toEqual({
    secure: true,
    httpOnly: true,
    sameSite: "Lax",
    path: "/",
    domain: CLIENT_HOST,
  });
}

/** Starts at the client's protected page and signs in at Kauth with a passkey. */
async function signInThroughClient(page: Page, username: string) {
  const refused = await page.goto(`${CLIENT_ORIGIN}/account`);
  expect(refused?.status()).toBe(401);
  await page.getByRole("link", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { name: "Sign in" })).toBeVisible();
  await expectCookie(page, "__Host-login");
  await submitSignIn(page, username);
  await page.waitForURL(`${CLIENT_ORIGIN}/account`);
  await expectCookie(page, "__Host-session");
  return {
    iss: await page.locator("#issuer").textContent(),
    sub: await page.locator("#subject").textContent(),
  };
}

test("signs in to the example client and keeps the identity across a rename", async () => {
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const { memberId, clientId, clientSecret } = await setUp(admin, member, [`${CLIENT_ORIGIN}/`]);
  example = await startExampleClient({
    clientId,
    clientSecret,
    port: front.upstreamPort,
    kauthPort,
  });
  const { received, codes, failures } = await recordReceived(member);

  expect(await signInThroughClient(member, MEMBER)).toEqual({ iss: ORIGIN, sub: memberId });

  await admin.goto(`${ORIGIN}/console`);
  await admin.locator(`#open-account-${memberId}`).click();
  await admin.locator(`#rename-${memberId}`).click();
  const dialog = admin.locator("#rename-dialog");
  await dialog.getByLabel("New name").fill(NEW_MEMBER);
  await dialog.getByRole("button", { name: "Save" }).click();
  await expectStatus(admin, CONSOLE_MESSAGES.renamed);

  await member.context().clearCookies();
  expect(await signInThroughClient(member, NEW_MEMBER)).toEqual({ iss: ORIGIN, sub: memberId });

  // Positive controls first: empty inputs would pass the leak scan.
  await expect.poll(() => logEvents().filter((e) => e.event === "token_issued").length).toBe(2);
  expect(codes.length).toBe(2);
  expect(clientSecret.length > 0, "a client secret").toBe(true);
  expect(example.output().includes("listening on"), "client output").toBe(true);

  const cookies = JSON.stringify(await member.context().cookies());
  const browserSaw = [...(await received()), cookies];
  expect(failures, "paths whose body could not be read").toEqual([]);
  expect(browserSaw.some((s) => s.includes('id="subject"')), "bodies are recorded").toBe(true);
  const logs = () => [readFileSync(env("KAUTH_E2E_LOG_FILE"), "utf8"), example!.output()];
  // Indexes only: a failure must not print the value.
  const found = (surfaces: string[], values: string[]) =>
    surfaces.flatMap((surface, at) =>
      values.flatMap((value, index) => (surface.includes(value) ? [[at, index]] : [])),
    );
  expect(found(browserSaw, [clientSecret, "eyJ"]), "received by the browser").toEqual([]);
  expect(found(logs(), [clientSecret, "eyJ", ...codes]), "in a log").toEqual([]);

  // After the scan of what the browser received, because this redirect carries the ID token.
  await member.getByRole("button", { name: "Sign out of Kauth too" }).click();
  // Back at the application, which the sample asked for through discovery.
  await member.waitForURL(`${CLIENT_ORIGIN}/`);
  await expect
    .poll(() => logEvents().filter((e) => e.event === "sign_out_by_application" && e.ended).length)
    .toBe(1);
  await member.getByRole("link", { name: "Sign in" }).click();
  await expect(member.getByRole("heading", { name: "Sign in" })).toBeVisible();
  expect(found(logs(), [clientSecret, "eyJ", ...codes]), "in a log after sign-out").toEqual([]);

  writeFileSync(scratch("web-client.json"), JSON.stringify({ memberId, clientId }), {
    mode: 0o600,
  });
});
