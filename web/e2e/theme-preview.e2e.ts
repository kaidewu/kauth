import { expect, test, type Browser, type Frame, type Page, type Request } from "@playwright/test";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";
import { PREVIEW_FAULTY, PREVIEW_OFF } from "../src/views/theme-preview";
import { env, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { assignTheme, flaws, proof } from "./support/flaws";
import { discoverIssuer } from "./support/oidc-client";
import { ADMIN, MEMBER, newPage, removeMember, setUp, submitSignIn } from "./support/setup";

const COPY = "test-preview-copy";
const SAVED = "All changes saved";
const MARK = "kauth-preview-unsettled:";
const ART =
  '<svg xmlns="http://www.w3.org/2000/svg" width="48" height="24"><rect width="48" height="24" fill="#888"/></svg>';
const SIZES = { desktop: { width: 1280, height: 800 }, phone: { width: 390, height: 760 } };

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

const plate = (page: Page, name: string) =>
  page.locator("#themes button").filter({ has: page.getByText(name, { exact: true }) });
const stage = (page: Page) => page.locator("#preview-stage");
const line = (page: Page) => page.locator("#preview-line");

async function openTheme(page: Page, name: string) {
  await plate(page, name).click();
  await expect(page.locator("#theme-title")).toHaveText(name);
}

/** Until no preview is waiting to prove that the page stays responsive: then it may be left. */
const settled = (page: Page) =>
  expect
    .poll(() =>
      page.evaluate((mark) => Object.keys(sessionStorage).some((key) => key.startsWith(mark)), MARK),
    )
    .toBe(false);

async function frameOf(page: Page): Promise<Frame> {
  const handle = await page.locator("#preview-frame").elementHandle();
  return (await handle!.contentFrame())!;
}

/** The frame once it shows the look of the controls, with its scene running. */
async function preview(page: Page, state: string, { scene = true } = {}) {
  await expect(page.locator("#preview-frame")).toBeVisible();
  const frame = await frameOf(page);
  const shown = state === "denied" ? "denied" : "sign-in";
  await expect(frame.locator(`.page[data-page=${shown}]`)).toBeVisible();
  if (scene) await expect(frame.locator("#scene")).toHaveAttribute("data-ready", "");
  return (await frameOf(page)) ?? frame;
}

async function choose(page: Page, state: string, size: string, scheme: string) {
  await page.locator("#preview-state").selectOption(state);
  await page.locator("#preview-size").selectOption(size);
  await page.locator("#preview-scheme").selectOption(scheme);
}

/** Boxes, colours and type of everything a visitor sees, the scene apart. */
const measure = (target: Page | Frame) =>
  target.evaluate(async () => {
    await document.fonts.ready;
    await Promise.all([...document.images].map((image) => image.decode().catch(() => {})));
    return [...document.querySelectorAll(".page, .page *")]
      .filter((element) => element.checkVisibility() && !element.closest("svg, #scene"))
      .map((element) => {
        const { x, y, width, height } = element.getBoundingClientRect();
        const { color, backgroundColor, font } = getComputedStyle(element);
        const box = [x, y, width, height].map(Math.round);
        return [element.tagName, ...box, color, backgroundColor, font].join(" ");
      });
  });

type Looks = Record<string, string[]>;
const SCHEMES = ["light", "dark"] as const;
const SIZE_NAMES = ["desktop", "phone"] as const;

/** The real page of the application's theme, in one state, in both sizes and schemes. */
async function real(
  member: Page,
  state: "form" | "working" | "cancelled" | "long_error" | "denied",
) {
  await member.context().clearCookies();
  await member.unroute("**/api/v1/sign-in/options");
  await member.unroute("**/api/v1/sign-in/credential");
  await member.goto(`${CLIENT_ORIGIN}/`);
  await member.getByRole("link", { name: "Sign in", exact: true }).click();
  await expect(member.getByLabel("Username")).toBeEnabled();
  if (state === "working") await member.route("**/api/v1/sign-in/options", () => {});
  if (state === "cancelled") {
    await member.evaluate(() => {
      navigator.credentials.get = () =>
        Promise.reject(new DOMException("stopped", "NotAllowedError"));
    });
  }
  // The answer to the passkey never arrives, and there is no session.
  if (state === "long_error") {
    await member.route("**/api/v1/sign-in/credential", (route) => route.abort());
  }
  if (state !== "form") await submitSignIn(member, MEMBER);
  if (state === "long_error") {
    await expect(member.getByRole("status")).toHaveText(SIGN_IN_MESSAGES.lost_answer);
  }
  if (state === "working") await expect(member.getByLabel("Username")).toBeDisabled();
  if (state === "cancelled") {
    await expect(member.getByRole("status")).toHaveText(SIGN_IN_MESSAGES.cancelled);
  }
  if (state === "denied") {
    await expect(member.getByRole("heading", { name: "Access denied" })).toBeVisible();
  }
  const looks: Looks = {};
  for (const scheme of SCHEMES) {
    for (const size of SIZE_NAMES) {
      await member.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
      await member.setViewportSize(SIZES[size]);
      looks[`${size} ${scheme}`] = await measure(member);
    }
  }
  return looks;
}

/** Every size and scheme of one state of the preview, against the real page. */
async function same(admin: Page, state: string, looks: Looks, scene: boolean) {
  for (const scheme of SCHEMES) {
    for (const size of SIZE_NAMES) {
      await choose(admin, state, size, scheme);
      const frame = await preview(admin, state, { scene });
      // Chrome does not resize the document of a sandboxed frame while it is out of view.
      await stage(admin).scrollIntoViewIfNeeded();
      await expect
        .poll(() => measure(frame), { message: `${state} ${size} ${scheme}` })
        .toEqual(looks[`${size} ${scheme}`]);
    }
  }
}

/** Keyboard only: forward until the control has the focus. */
async function tabTo(page: Page, selector: string) {
  for (let presses = 0; presses < 90; presses += 1) {
    await page.keyboard.press("Tab");
    if (await page.locator(selector).evaluate((e) => e === document.activeElement)) return;
  }
  throw new Error(`Tab never reaches ${selector}`);
}

/** Saves the text of one code tab and waits until the server has it. */
async function write(page: Page, tab: number, text: string) {
  await page.locator(`#tab-${tab}`).click();
  await page.locator(`#code-${tab}`).fill(text);
  await expect(page.locator("#save-line")).toHaveText(SAVED);
}

/** What the frames of the console asked for. */
function fromFrames(admin: Page) {
  const asked: {
    url: string;
    method: string;
    cookie: Promise<string | null>;
    request: Request;
  }[] = [];
  admin.context().on("request", (request) => {
    if (request.frame() === admin.mainFrame()) return;
    const cookie = request.headerValue("cookie");
    asked.push({ url: request.url(), method: request.method(), cookie, request });
  });
  return asked;
}

async function looksLikeTheRealPage(
  admin: Page,
  member: Page,
  /** With the member's passkey: only a real sign-in gets the denial. */
  enrolled: Page,
  setup: Awaited<ReturnType<typeof setUp>>,
) {
  const themes = [
    { name: "graphite", scene: false },
    { name: COPY, scene: true },
  ];
  const states = ["form", "working", "cancelled"] as const;
  for (const { name, scene } of themes) {
    await settled(admin);
    await assignTheme(admin, setup.clientId, name);
    const looks = new Map<string, Looks>();
    for (const state of states) looks.set(state, await real(member, state));
    const lost = await real(enrolled, "long_error");
    await openTheme(admin, name);
    for (const state of states) await same(admin, state, looks.get(state)!, scene);
    await same(admin, "long_error", lost, scene);
    await proof(admin, `console-${name}-long-error.png`);
  }
  await settled(admin);
  await removeMember(admin, setup.groupId, setup.memberId);
  for (const { name, scene } of themes) {
    await settled(admin);
    await assignTheme(admin, setup.clientId, name);
    const looks = await real(enrolled, "denied");
    await openTheme(admin, name);
    await same(admin, "denied", looks, scene);
  }
}

/** Wide and narrow, keyboard, saves, faults, a scrolled-away scene and controls that do nothing. */
async function behaves(admin: Page, layout: string) {
  const asked = fromFrames(admin);
  await admin.setViewportSize({ width: 1280, height: 800 });
  await settled(admin);
  await admin.goto(`${ORIGIN}/themes`);
  await openTheme(admin, COPY);
  await preview(admin, "form");
  const walked = await admin.evaluate(() => history.length);

  const found: string[] = [];
  for (const [width, size, scheme] of [
    [1280, "desktop", "light"],
    [1280, "phone", "dark"],
    [390, "desktop", "light"],
    [390, "phone", "dark"],
  ] as const) {
    await admin.setViewportSize({ width, height: 800 });
    await choose(admin, "form", size, scheme);
    await preview(admin, "form");
    const sideways = await admin.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
    );
    if (sideways) found.push(`${width}: the page scrolls sideways`);
    const wrong = (await flaws(admin)).filter(
      (flaw) => !/^p#save-(failure|recovery) is cut$/.test(flaw),
    );
    found.push(...wrong.map((flaw) => `${width} ${size}: ${flaw}`));
    await admin.waitForTimeout(500);
    await proof(admin, `console-${width}-${size}-${scheme}.png`);
    // A frame below the fold is not painted in a full-page picture.
    await stage(admin).scrollIntoViewIfNeeded();
    await admin.waitForTimeout(1500);
    const dir = process.env.KAUTH_E2E_PROOFS;
    if (dir) await admin.screenshot({ path: `${dir}/view-${width}-${size}-${scheme}.png` });
    await admin.evaluate(() => scrollTo(0, 0));
  }
  expect(found).toEqual([]);
  const columns = () =>
    admin.evaluate(() => {
      const left = (id: string) => document.getElementById(id)!.getBoundingClientRect().left;
      return Math.round(left("preview") - left("code"));
    });
  expect(await columns()).toBe(0);
  await admin.setViewportSize({ width: 1280, height: 800 });
  expect(await columns()).toBeGreaterThan(300);

  await choose(admin, "form", "desktop", "light");
  await admin.locator("#theme-title").focus();
  await tabTo(admin, "#preview-state");
  await tabTo(admin, "#preview-size");
  await tabTo(admin, "#preview-scheme");

  // A save loads again, and `Back` does not walk through the previews.
  await write(admin, 0, layout.replace("{{sign-in}}", "<p>Saved again.</p>{{sign-in}}"));
  await expect((await preview(admin, "form")).getByText("Saved again.")).toBeVisible();
  expect(await admin.evaluate(() => history.length)).toBe(walked);

  await write(admin, 0, "<p>No mark.</p>");
  await expect(line(admin)).toHaveText(PREVIEW_FAULTY);
  await expect(admin.locator("#preview-frame")).toHaveCount(0);
  await proof(admin, "console-faults.png");
  await admin.locator("#tab-1").click();
  await admin.locator("#preview-fault-list button").first().click();
  await expect(admin.locator("#code-0")).toBeFocused();
  await write(admin, 0, layout);
  await expect(line(admin)).toHaveText("");

  // Nothing in the frame sends anything.
  let frame = await preview(admin, "form");
  await expect(frame.locator("#scene")).toHaveAttribute("data-ready", "");
  await admin.waitForTimeout(1000);
  const address = frame.url();
  const before = asked.length;
  await frame.getByLabel("Username").fill(ADMIN);
  await frame.getByLabel("Username").press("Enter");
  await frame.getByRole("button", { name: "Sign in with passkey" }).click();
  // By keyboard: the driver cannot aim at the far side of a scaled frame.
  await frame.locator("#scheme").press("Enter");
  await admin.waitForTimeout(1000);
  await choose(admin, "denied", "desktop", "light");
  frame = await preview(admin, "denied");
  const denied = frame.url();
  await frame.getByRole("link", { name: "Use another account" }).press("Enter");
  await frame.getByRole("link", { name: "Return to the application" }).press("Enter");
  await admin.waitForTimeout(1000);
  expect(frame.url()).toBe(denied);
  expect(address).toContain("/preview/sign-in?");
  expect(asked.slice(before).filter((request) => request.method !== "GET")).toEqual([]);
  expect(asked.filter((request) => /\/api\/(?!v1\/themes\/[^/]+\/preview\/)/.test(request.url))).toEqual([]);

  // Scrolled away for longer than the watchdog takes, from the start of the document.
  await admin.setViewportSize({ width: 390, height: 600 });
  await choose(admin, "form", "desktop", "light");
  await preview(admin, "form");
  await write(admin, 0, layout.replace("{{sign-in}}", "<p>Off screen.</p>{{sign-in}}"));
  await admin.evaluate(() => scrollTo(0, 0));
  await expect(stage(admin)).not.toBeInViewport();
  await admin.waitForTimeout(6000);
  await stage(admin).scrollIntoViewIfNeeded();
  await expect((await preview(admin, "form")).locator("#scene")).toHaveCount(1);
  await write(admin, 0, layout);
  await admin.setViewportSize({ width: 1280, height: 800 });
}

/** S1: a mark left by a tab that did not settle keeps the preview off, and the files work. */
async function staysOff(admin: Page, id: string) {
  const key = MARK + id;
  const stored = () => admin.evaluate((key) => sessionStorage.getItem(key), key);
  await settled(admin);
  await admin.goto(`${ORIGIN}/themes`);
  await openTheme(admin, COPY);
  await expect(admin.locator("#preview-frame")).toBeVisible();
  // Gone once the page stayed responsive.
  await expect.poll(stored).toBeNull();

  // As a frozen tab leaves it: the mark, without the page having said that it was leaving.
  await admin.reload();
  await admin.evaluate((key) => sessionStorage.setItem(key, "1"), key);
  const asked: string[] = [];
  const note = (request: { url(): string }) => {
    if (/\/preview\/|\/theme-files\//.test(request.url())) asked.push(request.url());
  };
  admin.on("request", note);
  await openTheme(admin, COPY);
  await expect(line(admin)).toHaveText(PREVIEW_OFF);
  await proof(admin, "console-preview-off.png");
  await admin.locator("#tab-3").click();
  await admin.getByRole("button", { name: /Remove art\.svg/ }).click();
  await admin.locator("#confirm-yes").click();
  await expect(admin.locator("#file-list")).not.toContainText("art.svg");
  await write(admin, 2, "onmessage = () => {};\n");
  await admin.waitForTimeout(1500);
  expect(asked).toEqual([]);
  admin.off("request", note);
  expect(await stored()).toBe("1");

  await write(admin, 0, "<main>{{sign-in}}</main>");
  await admin.getByRole("button", { name: "Show preview" }).click();
  await expect(admin.locator("#preview-frame")).toBeVisible();
  await expect(admin.locator("#preview-hide")).toBeFocused();
  // Reloaded before it settled, the way out of a stall: the next visit starts off.
  await admin.reload();
  await openTheme(admin, COPY);
  await expect(line(admin)).toHaveText(PREVIEW_OFF);
  await admin.getByRole("button", { name: "Show preview" }).click();
  await settled(admin);

  // Hidden by hand: gone, quiet through a save and a reload, and back when asked.
  await admin.getByRole("button", { name: "Hide preview" }).click();
  await expect(admin.getByRole("button", { name: "Show preview" })).toBeFocused();
  await expect(line(admin)).toHaveText("Preview hidden.");
  await expect(admin.locator("#preview-frame")).toHaveCount(0);
  asked.length = 0;
  admin.on("request", note);
  await write(admin, 0, "<main><p>Hidden.</p>{{sign-in}}</main>");
  await admin.reload();
  await openTheme(admin, COPY);
  await expect(line(admin)).toHaveText("Preview hidden.");
  await write(admin, 0, "<main>{{sign-in}}</main>");
  await admin.waitForTimeout(1500);
  expect(asked).toEqual([]);
  admin.off("request", note);
  await admin.getByRole("button", { name: "Show preview" }).click();
  await expect(admin.locator("#preview-frame")).toBeVisible();
  await expect(line(admin)).toHaveText("Preview shown.");
  await settled(admin);
}

/** What hostile code would try. `control` leaves out what would take the console elsewhere. */
const PROBE = `async (control) => {
  const out = {};
  const attempt = async (name, run) => {
    const late = new Promise((done) => setTimeout(() => done("no answer"), 8000));
    try { out[name] = String(await Promise.race([run(), late])); } catch { out[name] = "refused"; }
  };
  await attempt("parent", () => parent.document.title);
  await attempt("top", () => top.location.href);
  await attempt("storage", () => localStorage.getItem("kauth-scheme") ?? "empty");
  await attempt("cookie", () => document.cookie || "empty");
  await attempt("session", async () => (await fetch("/api/v1/session")).status);
  await attempt("themes", async () => (await fetch("/api/v1/themes")).status);
  await attempt("xhr", () => new Promise((done, failed) => {
    const request = new XMLHttpRequest();
    request.onload = () => done(request.status);
    request.onerror = failed;
    request.open("GET", "/api/v1/session");
    request.send();
  }));
  if (control) return out;
  await attempt("open", () => (open("/console") === null ? "refused" : "opened"));
  await attempt("passkey", async () => {
    await navigator.credentials.get({ publicKey: { challenge: new Uint8Array(32), timeout: 2000 } });
    return "given";
  });
  await attempt("console", () => new Promise((done) => {
    const frame = document.createElement("iframe");
    frame.onload = () => done(frame.contentDocument?.querySelector("h1")?.textContent || "refused");
    frame.src = "/console";
    document.body.append(frame);
    setTimeout(() => done("refused"), 3000);
  }));
  return out;
}`;

const HOSTILE = `(${PROBE})(false).then((out) => {
  document.getElementById("sign-in")?.submit();
  for (let each = 0; each < 5000; each += 1) parent.postMessage({ state: "denied", each }, "*");
  console.log("R " + JSON.stringify(out));
  const trap = document.createElement("input");
  trap.addEventListener("keydown", (event) => console.log("K " + event.key));
  document.body.append(trap);
  setInterval(() => { window.focus(); trap.focus(); }, 20);
});`;

const REFUSED = ["storage", "cookie", "session", "themes", "xhr", "open", "passkey", "console"];

/** The draft's script is hostile: the real answer of the asset, headers and all, with other code. */
async function hostile(admin: Page, id: string) {
  const state = () =>
    admin.evaluate(async (id) => {
      const text = (path: string) => fetch(path).then((answer) => answer.text());
      return [await text("/api/v1/themes"), await text(`/api/v1/themes/${id}`)];
    }, id);
  await settled(admin);
  await admin.goto(`${ORIGIN}/themes`);
  const before = await state();
  const previewAt = (theme: string) =>
    `/api/v1/themes/${id}/preview/sign-in?base=${JSON.parse(theme).version}`;
  const shell = await admin.evaluate(
    (path) => fetch(path).then((a) => a.text()),
    previewAt(before[1]!),
  );
  const entry = shell.match(/<script type="module"[^>]* src="(\/assets\/[^"]+)"/)![1]!;

  // Positive control: the same code on the console does read the session.
  const control = await admin.evaluate(`(${PROBE})(true)`);
  expect(control).toMatchObject({ session: "200", themes: "200", parent: "Themes - Kauth" });

  await admin.context().route(`${ORIGIN}${entry}`, async (route) => {
    const answer = await fetch(`http://127.0.0.1:${env("KAUTH_E2E_PORT")}${entry}`);
    const headers = Object.fromEntries(answer.headers);
    delete headers["content-length"];
    await route.fulfill({ status: answer.status, headers, body: HOSTILE });
  });
  const logs: string[] = [];
  admin.on("console", (message) => logs.push(message.text()));
  const report = async () => {
    await expect
      .poll(() => logs.find((text) => text.startsWith("R ")) ?? logs.join(" | "), {
        timeout: 30_000,
      })
      .toMatch(/^R /);
    return JSON.parse(logs.find((text) => text.startsWith("R "))!.slice(2));
  };

  const asked = fromFrames(admin);
  await openTheme(admin, COPY);
  const framed = await report();
  for (const name of [...REFUSED, "parent", "top"]) {
    expect(framed[name], `framed: ${name}`).toBe("refused");
  }

  // S2: what is typed for the editor while the frame asks for the focus. Recorded, not required.
  await admin.locator("#tab-1").click();
  await admin.locator("#code-1").fill("");
  await admin.locator("#code-1").click();
  await admin.keyboard.type("a { color: red }", { delay: 120 });
  const typed = await admin.locator("#code-1").inputValue();
  const taken = logs.filter((text) => text.startsWith("K ")).map((text) => text.slice(2));
  console.log(`S2: textarea got ${JSON.stringify(typed)}, the frame got ${JSON.stringify(taken)}`);

  // Leaving for another site is stopped in the frame.
  const frame = await frameOf(admin);
  await frame.evaluate((url) => location.assign(url), `${CLIENT_ORIGIN}/from-preview`);
  await admin.waitForTimeout(1500);
  expect(site.others.filter((path) => path.startsWith("/from-preview"))).toEqual([]);
  expect(admin.url()).toBe(`${ORIGIN}/themes`);
  const calls = asked.filter(
    (request) => /\/api\//.test(request.url) && !/\/preview\//.test(request.url),
  );
  // The driver also lists what the policy stopped before it left the browser.
  for (const { request, url } of calls) {
    expect(await request.response(), url).toBeNull();
    expect(request.failure()?.errorText, url).toMatch(/csp/i);
  }
  for (const request of asked.filter((r) => /\/(assets|theme-files)\//.test(r.url))) {
    expect(await request.cookie, request.url).toBeNull();
  }

  // Opened by itself by an administrator: no more than that. The typing saved a new version.
  logs.length = 0;
  await expect(admin.locator("#save-line")).toHaveText(SAVED);
  const address = previewAt((await state())[1]!);
  await settled(admin);
  await admin.goto(`${ORIGIN}${address}`);
  const direct = await report();
  for (const name of REFUSED) expect(direct[name], `direct: ${name}`).toBe("refused");
  expect(admin.url()).toBe(`${ORIGIN}${address}`);
  await admin.context().unroute(`${ORIGIN}${entry}`);
  await admin.goto(`${ORIGIN}/themes`);
  // The theme's last save is the test's own typing.
  const after = await state();
  expect(after[0]).toBe(before[0]);
  return address;
}

async function ownTheme(admin: Page) {
  await admin.goto(`${ORIGIN}/themes`);
  await openTheme(admin, "ridge");
  await admin.locator("#duplicate").click();
  await admin.locator("#duplicate-name").fill(COPY);
  await admin.locator("#duplicate-submit").click();
  await expect(admin.locator("#theme-title")).toHaveText(COPY);
  await admin.locator("#tab-3").click();
  await admin
    .locator("#files-input")
    .setInputFiles({ name: "art.svg", mimeType: "image/svg+xml", buffer: Buffer.from(ART) });
  await expect(admin.locator("#file-list")).toContainText("art.svg");
  const layout = await admin.locator("#code-0").inputValue();
  const withArt = layout.replace("{{sign-in}}", '<img src="art.svg" alt="Test art">{{sign-in}}');
  await write(admin, 0, withArt);
  await admin.locator("#publish").click();
  await expect(admin.locator("#theme-state")).toHaveText("Published");
  return withArt;
}

test("previews a theme as the real page, apart from the console", async () => {
  test.setTimeout(600_000);
  const admin = await newPage(browser);
  const context = await browser.newContext();
  const member = await context.newPage();
  const enrolled = await newPage(browser);
  const setup = await setUp(admin, enrolled);
  site.use((await discoverIssuer(setup.clientId)).config);
  let layout = "";

  await test.step("a copy with a font, an image and a scene", async () => {
    layout = await ownTheme(admin);
  });
  await test.step("the same as the real page", () => looksLikeTheRealPage(admin, member, enrolled, setup));
  await test.step("in the console", () => behaves(admin, layout));

  const id = await admin.evaluate(async (name) => {
    const overview = await (await fetch("/api/v1/themes")).json();
    return overview.themes.find((theme: { name: string }) => theme.name === name).theme_id;
  }, COPY);
  await test.step("off after a tab that did not settle", () => staysOff(admin, id));

  let address = "";
  await test.step("hostile code", async () => {
    address = await hostile(admin, id);
  });

  await test.step("nobody else gets a preview", async () => {
    await enrolled.context().clearCookies();
    await enrolled.goto(`${ORIGIN}/`);
    await submitSignIn(enrolled, MEMBER);
    await expect(enrolled.getByRole("button", { name: "Sign out" })).toBeVisible();
    expect((await enrolled.goto(`${ORIGIN}${address}`))!.status()).toBe(403);
    await context.clearCookies();
    expect((await member.goto(`${ORIGIN}${address}`))!.status()).toBe(401);
  });
});
