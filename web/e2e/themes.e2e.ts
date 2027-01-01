import { expect, test, type Browser, type Page } from "@playwright/test";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";
import { THEME_MESSAGES } from "../src/views/themes";
import { env, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { flaws, proof } from "./support/flaws";
import { discoverIssuer } from "./support/oidc-client";
import { ADMIN, MEMBER, newPage, removeMember, setUp, submitSignIn } from "./support/setup";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const OPTIONS = "**/api/v1/sign-in/options";
const WIDTHS = [390, 1280];
const SCHEMES = ["light", "dark"] as const;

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

/** Both schemes on a phone and a desktop, without a reload, so that the state stays. */
async function inspect(page: Page, state: string, found: string[]) {
  for (const colorScheme of SCHEMES) {
    for (const width of WIDTHS) {
      await page.emulateMedia({ colorScheme, reducedMotion: "reduce" });
      await page.setViewportSize({ width, height: 800 });
      const label = `${state}-${colorScheme}-${width}`;
      found.push(...(await flaws(page)).map((flaw) => `${label}: ${flaw}`));
      await proof(page, `${label}.png`);
    }
  }
}

/** The member on a page of their own, with everything it asks for and is told. */
function watch(page: Page) {
  const seen = {
    requests: [] as string[],
    outside: [] as string[],
    blockedByPolicy: [] as string[],
    documents: [] as { status: number; policy: string; opener: string }[],
  };
  page.on("request", (request) => {
    const url = new URL(request.url());
    seen.requests.push(url.pathname);
    // The only way out of Kauth is a navigation back to the client.
    const leaving = url.origin === CLIENT_ORIGIN && request.isNavigationRequest();
    const fromClient = request.frame().url().startsWith(CLIENT_ORIGIN);
    if (url.origin !== ORIGIN && !leaving && !fromClient) seen.outside.push(url.origin);
  });
  page.on("response", (response) => {
    if (new URL(response.url()).pathname !== "/oidc/authorize") return;
    if (response.status() === 303) return;
    const headers = response.headers();
    seen.documents.push({
      status: response.status(),
      policy: headers["content-security-policy"] ?? "",
      opener: headers["cross-origin-opener-policy"] ?? "",
    });
  });
  page.on("console", (message) => {
    if (message.text().includes("Content Security Policy")) {
      seen.blockedByPolicy.push(message.text());
    }
  });
  return seen;
}

async function unthemed(page: Page, path: string) {
  const asked: string[] = [];
  const record = (request: { url(): string }) => asked.push(new URL(request.url()).pathname);
  page.on("request", record);
  const response = (await page.goto(`${ORIGIN}${path}`))!;
  await page.waitForLoadState("networkidle");
  page.off("request", record);
  expect(asked.filter((url) => url.startsWith("/theme-files/"))).toEqual([]);
  return { body: (await response.body()).toString(), headers: response.headers() };
}

/** Type-ahead, because arrows on a closed select open a native menu on some systems. */
async function chooseByKeyboard(page: Page, key: string, theme: string) {
  const select = page.locator(`#use-${key}`);
  await select.focus();
  await page.keyboard.type(theme);
  await expect(select.locator("option:checked")).toHaveText(theme);
  await page.keyboard.press("Tab");
  await expect(page.locator(`#save-${key}`)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status")).toHaveText(THEME_MESSAGES.saved);
  await expect(select).toBeFocused();
}

test("signs in to an application through Graphite", async () => {
  test.setTimeout(300_000);
  const admin = await newPage(browser);
  const context = await browser.newContext();
  const member = await context.newPage();
  const authenticator = await addVirtualAuthenticator(member, { hasResidentKey: false });
  const anonymous = await (await browser.newContext()).newPage();
  const { memberId, groupId, clientId } = await setUp(admin, member);
  const discovered = await discoverIssuer(clientId);
  site.use(discovered.config);

  const rootBefore = await unthemed(anonymous, "/");
  const consoleBefore = await unthemed(admin, "/console");

  await admin.goto(`${ORIGIN}/themes`);
  await chooseByKeyboard(admin, clientId, "graphite");
  await admin.reload();
  await expect(admin.locator(`#use-${clientId} option:checked`)).toHaveText("graphite");

  const seen = watch(member);
  const found: string[] = [];
  const themed = member.locator(".page");
  const status = member.locator("#status");
  const field = member.getByLabel("Username");

  async function visit() {
    await member.goto(`${CLIENT_ORIGIN}/`);
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
  }
  /** A new visit without a session; the passkey stays in the authenticator. */
  async function open() {
    await context.clearCookies();
    await visit();
    await expect(themed).toHaveAttribute("data-page", "sign-in");
    await expect(field).toBeEnabled();
  }
  async function signsIn() {
    const before = site.callbacks.length;
    await submitSignIn(member, MEMBER);
    await member.waitForURL(`${CLIENT_ORIGIN}/done`);
    expect(site.callbacks.length).toBe(before + 1);
    expect([...site.callbacks[before]!.keys()].sort()).toEqual(["code", "iss", "state"]);
  }
  const fontStatus = () =>
    member.evaluate(() =>
      [...document.fonts].filter((f) => f.family.includes("Host Grotesk")).map((f) => f.status),
    );

  await open();
  await expect(themed).toHaveAttribute("data-state", "form");
  await expect.poll(fontStatus).toEqual(["loaded"]);
  await inspect(member, "form", found);

  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  await member.route(OPTIONS, async (route) => {
    await held;
    await route.fulfill({ status: 503, json: { error: "unavailable" } });
  });
  await submitSignIn(member, MEMBER);
  await expect(themed).toHaveAttribute("data-state", "working");
  await inspect(member, "working", found);
  release();
  await expect(status).toHaveText(SIGN_IN_MESSAGES.unavailable);
  await expect(themed).toHaveAttribute("data-state", "failed");
  await inspect(member, "failed", found);
  await member.unroute(OPTIONS);

  await authenticator.setUserVerified(false);
  await submitSignIn(member, MEMBER);
  await expect(themed).toHaveAttribute("data-state", "cancelled");
  await inspect(member, "cancelled", found);
  await authenticator.setUserVerified(true);
  await signsIn();

  // The font and the style one at a time: without the style the font is never asked for.
  for (const pattern of ["**/theme-files/**/*.woff2", "**/theme-files/**/theme.css"]) {
    let blocked = 0;
    await member.route(pattern, (route) => {
      blocked += 1;
      return route.abort();
    });
    await open();
    await expect.poll(() => blocked).toBeGreaterThan(0);
    if (pattern.endsWith("woff2")) await expect.poll(fontStatus).toEqual(["error"]);
    else await expect(member.locator(".panel")).toHaveCSS("border-top-style", "none");
    await signsIn();
    await member.unroute(pattern);
  }

  await removeMember(admin, groupId, memberId);
  await context.clearCookies();
  await visit();
  await submitSignIn(member, MEMBER);
  await expect(themed).toHaveAttribute("data-page", "denied");
  await expect(themed).toHaveAttribute("data-state", "denied");
  const back = member.getByRole("link", { name: "Return to the application" });
  await expect(back).toBeVisible();
  await inspect(member, "denied", found);
  const answered = site.callbacks.length;
  await back.click();
  await member.waitForURL(`${CLIENT_ORIGIN}/done`);
  expect(site.callbacks[answered]!.get("error")).toBe("access_denied");

  await admin.goto(`${ORIGIN}/themes`);
  await chooseByKeyboard(admin, "default", "graphite");
  await inspect(admin, "themes", found);

  const rootAfter = await unthemed(anonymous, "/");
  expect(rootAfter.body).toBe(rootBefore.body);
  expect((await unthemed(admin, "/console")).body).toBe(consoleBefore.body);
  await admin.context().clearCookies();
  await admin.goto(`${ORIGIN}/`);
  await submitSignIn(admin, ADMIN);
  await admin.waitForURL(`${ORIGIN}/console`);

  // Positive controls, so that empty lists below mean something.
  expect(seen.requests.some((path) => path.endsWith("/theme.css"))).toBe(true);
  expect(seen.requests.some((path) => path.endsWith("/host-grotesk.woff2"))).toBe(true);
  expect(seen.outside, "requests that left Kauth").toEqual([]);
  expect(seen.blockedByPolicy).toEqual([]);
  expect(seen.documents.map((d) => d.status)).toContain(403);
  for (const document of seen.documents) {
    expect(document.policy).toBe(rootBefore.headers["content-security-policy"]);
    expect(document.policy).not.toContain("sandbox");
    expect(document.opener).toBe("same-origin");
  }
  expect(found, "hard to read or cut off").toEqual([]);
  await discovered.close();
});
