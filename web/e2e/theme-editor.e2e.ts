import { expect, test, type Browser, type Locator, type Page } from "@playwright/test";
import { env, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { assignTheme, flaws, proof } from "./support/flaws";
import { discoverIssuer } from "./support/oidc-client";
import { ADMIN, newPage, setUp, submitSignIn } from "./support/setup";

const COPY = "test-ridge-copy";
const SECOND = "test-keyboard-copy";
const SAVES = "**/api/v1/themes/*/files/**";
const SAVED = "All changes saved";
const CONFLICT = "Not saved. Someone else changed this theme.";
const HOSTILE = [
  "<main>{{sign-in}}</main>",
  '<script>fetch("https://evil.invalid/")</script>',
  '<p onclick="alert(1)">x</p>',
  '<img src="https://evil.invalid/x.png" alt="">',
  '<iframe src="/"></iframe>',
  '<form action="https://evil.invalid/"></form>',
].join("\n");
const layout = (text: string) => `<p class="mark">Kauth</p>\n<p>${text}</p>\n<main>{{sign-in}}</main>\n`;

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
const code = (page: Page) => page.locator("#code-0");
const saveLine = (page: Page) => page.locator("#save-line");

async function openTheme(page: Page, name: string) {
  await plate(page, name).click();
  await expect(page.locator("#theme-title")).toHaveText(name);
  // A theme opens on `Basics`.
  await page.locator("#tab-0").click();
}

async function type(page: Page, text: string) {
  await code(page).fill(text);
  await expect(saveLine(page)).toHaveText(SAVED);
}

/** Both schemes on a desktop and two phones, without a reload, so that the state stays. */
async function inspect(page: Page, state: string, found: string[]) {
  for (const colorScheme of ["light", "dark"] as const) {
    for (const width of [1280, 390, 320]) {
      await page.emulateMedia({ colorScheme, reducedMotion: "reduce" });
      await page.setViewportSize({ width, height: 800 });
      const label = `${state}-${colorScheme}-${width}`;
      // These are for screen readers only: their one long line is clipped on purpose.
      const wrong = (await flaws(page)).filter(
        (flaw) => !/^p#save-(failure|recovery) is cut$/.test(flaw),
      );
      const sideways = await page.evaluate(
        () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
      );
      if (sideways) wrong.push("the page scrolls sideways");
      found.push(...wrong.map((flaw) => `${label}: ${flaw}`));
      await proof(page, `${label}.png`);
    }
  }
  await page.emulateMedia({ colorScheme: "light", reducedMotion: null });
  await page.setViewportSize({ width: 1280, height: 800 });
}

/** Keyboard only: forward until the control has the focus. */
async function tabTo(page: Page, target: Locator) {
  for (let presses = 0; presses < 80; presses += 1) {
    await page.keyboard.press("Tab");
    if (await target.evaluate((e) => e === document.activeElement)) return;
  }
  throw new Error(`Tab never reaches ${target}`);
}

test("edits and publishes a theme in the console", async () => {
  test.setTimeout(420_000);
  const admin = await newPage(browser);
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    reducedMotion: "reduce",
  });
  const member = await context.newPage();
  const { clientId } = await setUp(admin, await newPage(browser));
  const discovered = await discoverIssuer(clientId);
  site.use(discovered.config);
  const alerts: string[] = [];
  admin.on("dialog", (dialog) => {
    alerts.push(dialog.message());
    void dialog.dismiss();
  });

  /** The sign-in page of the application, as the next visitor gets it. */
  async function visit() {
    await context.clearCookies();
    await member.goto(`${CLIENT_ORIGIN}/`);
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
    await expect(member.getByLabel("Username")).toBeEnabled();
    await member.evaluate(() => document.fonts.ready.then(() => undefined));
  }
  /** Markup, style, scene code and boxes, without the address that names the version. */
  async function look(name: string) {
    await visit();
    await expect(member.locator("#scene")).toHaveAttribute("data-ready", "");
    // The scene paints a moment after it says it is ready; only the picture needs it.
    if (process.env.KAUTH_E2E_PROOFS) await member.waitForTimeout(1500);
    await proof(member, `${name}.png`);
    return member.evaluate(async () => {
      const text = (url: string) => fetch(url).then((answer) => answer.text());
      const style = document.querySelector<HTMLLinkElement>('link[href^="/theme-files/"]')!;
      const scene = document.querySelector<HTMLMetaElement>("meta[name=kauth-scene]")!;
      const page = document.querySelector(".page")!;
      return {
        markup: page.outerHTML.replace(/\/theme-files\/[^/"]+\//g, "/theme-files/_/"),
        style: await text(style.getAttribute("href")!),
        scene: (await text(scene.content)).match(/<template>[^<]*<\/template>/)![0],
        boxes: [...page.querySelectorAll("*")].map((element) => {
          const { x, y, width, height } = element.getBoundingClientRect();
          const { color, backgroundColor, font } = getComputedStyle(element);
          return [element.tagName, x, y, width, height, color, backgroundColor, font].join(" ");
        }),
      };
    });
  }
  const found: string[] = [];

  await test.step("a copy of Ridge looks like Ridge", async () => {
    await assignTheme(admin, clientId, "ridge");
    const ridge = await look("ridge-built-in");
    await admin.goto(`${ORIGIN}/themes`);
    await openTheme(admin, "ridge");
    await expect(code(admin)).toHaveJSProperty("readOnly", true);
    await expect(admin.locator("#publish")).toBeHidden();
    await inspect(admin, "built-in", found);
    await admin.locator("#duplicate").click();
    await admin.locator("#duplicate-name").fill(COPY);
    await inspect(admin, "duplicate", found);
    await admin.locator("#duplicate-submit").click();
    await expect(admin.locator("#theme-title")).toHaveText(COPY);
    await expect(admin.locator("#theme-state")).toHaveText("Draft");
    await expect(plate(admin, COPY)).toHaveAttribute("aria-pressed", "true");
    await inspect(admin, "editor", found);
    await admin.locator("#publish").click();
    await expect(admin.locator("#theme-state")).toHaveText("Published");
    await assignTheme(admin, clientId, COPY);
    expect(await look("ridge-copy")).toEqual(ridge);
  });

  await test.step("an edit reaches the next load only once published", async () => {
    await openTheme(admin, COPY);
    await type(admin, layout("First words."));
    await expect(admin.locator("#theme-state")).toHaveText("Published, with changes");
    await visit();
    await expect(member.getByText("First words.")).toHaveCount(0);
    await admin.locator("#discard").click();
    await inspect(admin, "confirm", found);
    await admin.getByRole("button", { name: "Cancel" }).click();
    await expect(code(admin)).toHaveValue(layout("First words."));
    await admin.locator("#publish").click();
    await expect(admin.locator("#theme-state")).toHaveText("Published");
    await visit();
    await expect(member.getByText("First words.")).toBeVisible();
  });

  await test.step("two tabs conflict and either side can win", async () => {
    const other = await admin.context().newPage();
    await other.goto(`${ORIGIN}/themes`);
    await openTheme(other, COPY);
    await type(admin, layout("From the first tab."));
    await code(other).fill(layout("From the second tab."));
    await expect(saveLine(other)).toHaveText(CONFLICT);
    await inspect(other, "conflict", found);
    await other.locator("#load-saved").click();
    await other.locator("#confirm-yes").click();
    await expect(code(other)).toHaveValue(layout("From the first tab."));
    await expect(saveLine(other)).toHaveText(SAVED);

    await type(other, layout("The second tab again."));
    await code(admin).fill(layout("Mine wins."));
    await expect(saveLine(admin)).toHaveText(CONFLICT);
    await expect(code(admin)).toHaveValue(layout("Mine wins."));
    await admin.locator("#save-mine").click();
    await expect(saveLine(admin)).toHaveText(SAVED);
    await other.reload();
    await openTheme(other, COPY);
    await expect(code(other)).toHaveValue(layout("Mine wins."));
    await other.close();
  });

  await test.step("a hostile layout sent through the API is never published", async () => {
    const answer = await admin.evaluate(
      async ({ name, text }) => {
        const themes = (await (await fetch("/api/v1/themes")).json()).themes;
        const id = themes.find((theme: { name: string }) => theme.name === name).theme_id;
        const path = `/api/v1/themes/${id}`;
        const { version } = await (await fetch(path)).json();
        const saved = await fetch(`${path}/files/login.html?base=${version}`, {
          method: "PUT",
          headers: { "content-type": "application/octet-stream" },
          body: text,
        });
        const base = (await saved.json()).version;
        const published = await fetch(`${path}/publication?base=${base}`, { method: "POST" });
        return { saved: saved.status, published: published.status, body: await published.json() };
      },
      { name: COPY, text: HOSTILE },
    );
    expect(answer.saved).toBe(200);
    expect(answer.published).toBe(422);
    expect(answer.body.error).toBe("theme_faulty");
    await visit();
    await expect(member.getByText("First words.")).toBeVisible();
    await expect(member.locator(".page script, .page iframe:not(#scene), .page [onclick]")).toHaveCount(0);

    await admin.reload();
    await openTheme(admin, COPY);
    await expect(code(admin)).toHaveValue(HOSTILE);
    await admin.locator("#publish").click();
    await expect(admin.locator("#faults")).toBeFocused();
    await inspect(admin, "faults", found);
    const fault = admin.locator("#fault-list button").filter({ hasText: "line 2:" }).first();
    await fault.click();
    await expect(code(admin)).toBeFocused();
    const selected = await code(admin).evaluate((area: HTMLTextAreaElement) =>
      area.value.slice(area.selectionStart, area.selectionEnd),
    );
    expect(selected).toBe(HOSTILE.split("\n")[1]);
    await expect(admin.locator("#fault-list script, #fault-list iframe")).toHaveCount(0);
    expect(alerts).toEqual([]);
  });

  await test.step("the keyboard alone does the whole round", async () => {
    await admin.reload();
    await expect(plate(admin, "ridge")).toBeVisible();
    await tabTo(admin, plate(admin, "ridge"));
    await admin.keyboard.press("Enter");
    await expect(admin.locator("#theme-title")).toHaveText("ridge");
    await expect(admin.locator("#theme-title")).toBeFocused();
    await expect(plate(admin, "ridge")).toHaveAccessibleDescription(/application/i);
    await tabTo(admin, admin.locator("#duplicate"));
    await admin.keyboard.press("Enter");
    await expect(admin.locator("#duplicate-name")).toBeFocused();
    await admin.keyboard.type(SECOND);
    await admin.keyboard.press("Enter");
    await expect(admin.locator("#theme-title")).toHaveText(SECOND);
    await expect(admin.locator("#theme-title")).toBeFocused();
    await tabTo(admin, admin.locator("#tab-basics"));
    await admin.keyboard.press("ArrowRight");
    await expect(admin.locator("#tab-0")).toBeFocused();
    await admin.keyboard.press("ArrowRight");
    await expect(admin.locator("#tab-1")).toBeFocused();
    await expect(admin.locator("#code-1")).toBeVisible();
    await admin.keyboard.press("End");
    await expect(admin.locator("#panel-3")).toBeVisible();
    await admin.keyboard.press("ArrowLeft");
    await expect(admin.locator("#code-2")).toBeVisible();
    await admin.keyboard.press("Home");
    await expect(admin.locator("#panel-basics")).toBeVisible();
    await admin.keyboard.press("ArrowRight");
    await tabTo(admin, code(admin));
    await admin.keyboard.type("<p>Typed by keyboard.</p>\n");
    await expect(saveLine(admin)).toHaveText(SAVED);
    // Tab leaves the text: the next control backwards is the tab strip.
    await admin.keyboard.press("Shift+Tab");
    await expect(admin.locator("#tab-0")).toBeFocused();
    await admin.keyboard.press("Shift+Tab");
    await expect(admin.locator("#publish")).toBeFocused();
    await admin.keyboard.press("Enter");
    await expect(admin.locator("#theme-state")).toHaveText("Published");
  });

  await test.step("leaving with unsaved text warns, and only then", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    await admin.route(SAVES, async (route) => {
      await held;
      await route.continue();
    });
    await code(admin).click();
    await admin.keyboard.type("Not yet saved. ");
    admin.removeAllListeners("dialog");
    const warned = admin.waitForEvent("dialog");
    void admin.reload({ timeout: 5_000 }).catch(() => {});
    const dialog = await warned;
    expect(dialog.type()).toBe("beforeunload");
    await dialog.dismiss();
    await expect(code(admin)).toHaveValue(/Not yet saved\. /);
    release();
    await expect(saveLine(admin)).toHaveText(SAVED);
    await admin.unroute(SAVES);
    const after: string[] = [];
    admin.on("dialog", (late) => {
      after.push(late.type());
      void late.accept();
    });
    await admin.reload();
    await openTheme(admin, SECOND);
    expect(after).toEqual([]);
  });

  await test.step("signing out saves what is typed first", async () => {
    const sent: string[] = [];
    admin.on("response", (response) => {
      const method = response.request().method();
      if (method !== "GET") sent.push(`${method} ${response.status()}`);
    });
    await type(admin, layout("Before signing out."));
    sent.length = 0;
    await code(admin).fill(layout("Typed just before signing out."));
    await admin.locator("#sign-out").click();
    await admin.waitForURL(`${ORIGIN}/`);
    expect(sent).toEqual(["PUT 200", "DELETE 204"]);
    await submitSignIn(admin, ADMIN);
    await admin.waitForURL(`${ORIGIN}/console`);
    await admin.goto(`${ORIGIN}/themes`);
    await openTheme(admin, SECOND);
    await expect(code(admin)).toHaveValue(layout("Typed just before signing out."));

    // What cannot be saved is asked about, and staying keeps the text.
    await admin.route(SAVES, (route) => route.abort());
    await code(admin).fill(layout("Cannot be saved."));
    await admin.locator("#sign-out").click();
    await expect(admin.locator("#confirm-title")).toHaveText("Sign out without saving?");
    await admin.getByRole("button", { name: "Cancel" }).click();
    await expect(code(admin)).toHaveValue(layout("Cannot be saved."));
    await admin.unroute(SAVES);
  });

  expect(found, "hard to read or cut off").toEqual([]);
  await discovered.close();
});
