import { randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { expect, test, type Browser, type Request } from "@playwright/test";
import * as client from "openid-client";
import { SIGN_OUT_HEADINGS } from "../src/views/sign-out";
import {
  env,
  expectAbsentFromLog,
  launchChrome,
  logEvents,
  ORIGIN,
  scratch,
} from "./support/browser";
import { CALLBACK, CLIENT_ORIGIN, startClientSite, tokenRequest } from "./support/client-site";
import { discoverIssuer } from "./support/oidc-client";
import { MEMBER, newPage, setUp, submitSignIn } from "./support/setup";

const SIGNED_OUT = `${CLIENT_ORIGIN}/signed-out`;
// Registered without the slash: with it, it is another address.
const BARE = CLIENT_ORIGIN;
const LOGOUT = `${ORIGIN}/oidc/logout`;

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

/** Names of what a request to Kauth carried, so that a failure prints no value. */
async function carried(request: Request) {
  const headers = await request.allHeaders();
  return {
    site: headers["sec-fetch-site"],
    session: /(^|; )__Host-kauth_session=/.test(headers.cookie ?? ""),
  };
}

test("signs out of Kauth from an application on another site", async () => {
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const { memberId, clientId, clientSecret } = await setUp(admin, member, [SIGNED_OUT, BARE]);
  const discovered = await discoverIssuer(clientId);
  expect(discovered.config.serverMetadata().end_session_endpoint).toBe(LOGOUT);
  site.use(discovered.config, "openid offline_access");

  const secrets: string[] = [];
  const heading = (name: string) => expect(member.getByRole("heading", { name })).toBeVisible();
  const token = (parameters: Record<string, string>) =>
    tokenRequest(env("KAUTH_E2E_PORT"), clientId, clientSecret, parameters);
  const renew = (refresh: string) =>
    token({ grant_type: "refresh_token", refresh_token: refresh });

  /** Enters the application. `asks` says whether Kauth must ask for the passkey. */
  async function enter(asks: boolean) {
    const count = site.callbacks.length;
    await member.goto(`${CLIENT_ORIGIN}/`);
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
    if (asks) {
      await heading("Sign in");
      await submitSignIn(member, MEMBER);
    }
    await expect.poll(() => site.callbacks.length).toBe(count + 1);
    await heading("Back at the client");
    const answer = await token({
      grant_type: "authorization_code",
      code: site.callbacks[count]!.get("code")!,
      redirect_uri: CALLBACK,
      code_verifier: site.attempts.at(-1)!.verifier,
    });
    expect(answer.status).toBe(200);
    secrets.push(answer.id_token!, answer.refresh_token!);
    return { idToken: answer.id_token!, refresh: answer.refresh_token! };
  }

  /** Leaves through the client's page, by its link or by its form. */
  async function leave(by: "link" | "form", parameters: Record<string, string>) {
    site.leaveWith(client.buildEndSessionUrl(discovered.config, parameters));
    if (parameters.state) secrets.push(parameters.state);
    await member.goto(`${CLIENT_ORIGIN}/leave`);
    if (by === "link") await member.getByRole("link", { name: "Sign out by link" }).click();
    else await member.getByRole("button", { name: "Sign out by form" }).click();
  }

  async function expectRenewalRefused(refresh: string) {
    const refused = await renew(refresh);
    expect([refused.status, refused.error]).toEqual([400, "invalid_grant"]);
  }

  const requests: Request[] = [];
  member.on("request", (request) => {
    if (new URL(request.url()).origin === ORIGIN) requests.push(request);
  });
  const sent = (path: string) => requests.find((r) => new URL(r.url()).pathname === path)!;
  const expectHeading = async (state: keyof typeof SIGN_OUT_HEADINGS) => {
    const title = member.getByRole("heading", { name: SIGN_OUT_HEADINGS[state] });
    await expect(title).toBeFocused();
  };
  const press = async (key: string, button: string) => {
    await member.keyboard.press(key);
    await expect(member.getByRole("button", { name: button, exact: true })).toBeFocused();
  };

  // A cross-site form without a token: Kauth asks, and "stay" by keyboard keeps the session.
  let tokens = await enter(true);
  requests.length = 0;
  await leave("form", { post_logout_redirect_uri: SIGNED_OUT, state: "state-asked" });
  await expectHeading("confirm");
  await expect(member.getByText(`Signed in as ${MEMBER}.`)).toBeVisible();
  // The `Lax` cookie stays behind with the other site's POST and goes with the page's own call.
  expect(await carried(sent("/oidc/logout"))).toEqual({ site: "cross-site", session: false });
  expect(await carried(sent("/api/v1/sign-out"))).toEqual({ site: "same-origin", session: true });
  // Vite kept the placeholder, the server filled it and the script removed it.
  await expect(member.locator('meta[name="sign-out-request"]')).toHaveCount(0);
  await press("Tab", "Sign out");
  await press("Tab", "Stay signed in");
  await member.keyboard.press("Enter");
  await expectHeading("kept");
  const kept = await renew(tokens.refresh);
  expect(kept.status).toBe(200);
  secrets.push(kept.refresh_token!);
  await enter(false);

  // A link without a token: it asks, and "yes" returns with the state.
  // First the call fails: from the alarm text, the next stop is "Try again".
  await member.route("**/api/v1/sign-out", (route) => route.abort());
  await leave("link", { post_logout_redirect_uri: SIGNED_OUT, state: "state-confirmed" });
  await expect(member.locator("#status")).toBeFocused();
  await press("Tab", "Try again");
  await member.unroute("**/api/v1/sign-out");
  await member.keyboard.press("Enter");
  await expectHeading("confirm");
  expect(member.url(), "the query is gone from the address").toBe(LOGOUT);
  await member.getByRole("button", { name: "Sign out", exact: true }).click();
  await member.waitForURL(`${SIGNED_OUT}?state=state-confirmed`);
  await expectRenewalRefused(kept.refresh_token!);

  // A cross-site form with the token: at once, and no later request to Kauth shows it.
  tokens = await enter(true);
  requests.length = 0;
  await leave("form", {
    id_token_hint: tokens.idToken,
    post_logout_redirect_uri: SIGNED_OUT,
    state: "state-at-once",
  });
  await member.waitForURL(`${SIGNED_OUT}?state=state-at-once`);
  expect(await carried(sent("/api/v1/sign-out"))).toEqual({ site: "same-origin", session: true });
  const shown = await Promise.all(
    requests.map(async (r) => `${r.url()} ${JSON.stringify(await r.allHeaders())}`),
  );
  expect(shown.length).toBeGreaterThan(1);
  expect(shown.filter((text) => text.includes("eyJ")).length, "requests showing a token").toBe(0);
  await expectRenewalRefused(tokens.refresh);

  // A link with the token, to the address without a slash: at once.
  tokens = await enter(true);
  await leave("link", { id_token_hint: tokens.idToken, post_logout_redirect_uri: BARE });
  await member.waitForURL(`${CLIENT_ORIGIN}/`);
  await expectRenewalRefused(tokens.refresh);

  // An unregistered address, and a `client_id` that is not the token's: signed out, no return.
  const unreturned: Record<string, string>[] = [
    { post_logout_redirect_uri: `${CLIENT_ORIGIN}/` },
    { post_logout_redirect_uri: SIGNED_OUT, client_id: randomUUID() },
  ];
  for (const parameters of unreturned) {
    tokens = await enter(true);
    await leave("link", { id_token_hint: tokens.idToken, ...parameters });
    await expectHeading("signed_out");
    await expect(member.getByRole("link", { name: "Sign in" })).toBeVisible();
    expect(member.url()).toBe(LOGOUT);
    await expectRenewalRefused(tokens.refresh);
  }
  await enter(true);

  // Positive control first: an empty log would pass the leak scan.
  const ended = () => logEvents().filter((e) => e.event === "sign_out_by_application");
  await expect.poll(() => ended().length).toBe(5);
  expect(ended().map((e) => [e.ended, e.proven])).toEqual([
    [true, false],
    ...Array.from({ length: 4 }, () => [true, true]),
  ]);
  expectAbsentFromLog([clientSecret, "eyJ", SIGNED_OUT, ...secrets]);

  writeFileSync(scratch("sign-out.json"), JSON.stringify({ memberId, clientId }), { mode: 0o600 });
  await discovered.close();
});
