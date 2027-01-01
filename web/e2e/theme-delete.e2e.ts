import { expect, test, type Browser, type Locator, type Page } from "@playwright/test";
import { env, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { assignTheme, flaws, proof } from "./support/flaws";
import { discoverIssuer } from "./support/oidc-client";
import { MEMBER, newPage, setUp, submitSignIn } from "./support/setup";

const FIRST = "test-ember";
const NAME = "test-cinder";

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

async function openTheme(page: Page, name: string) {
  await plate(page, name).click();
  await expect(page.locator("#theme-title")).toHaveText(name);
}

/** Keyboard only: forward until the control has the focus. */
async function tabTo(page: Page, target: Locator) {
  for (let presses = 0; presses < 80; presses += 1) {
    await page.keyboard.press("Tab");
    if (await target.evaluate((e) => e === document.activeElement)) return;
  }
  throw new Error(`Tab never reaches ${target}`);
}

/** Both schemes, wide and narrow, without a reload, so that the state stays. */
async function inspect(page: Page, state: string, found: string[]) {
  for (const colorScheme of ["light", "dark"] as const) {
    for (const width of [1280, 320]) {
      await page.emulateMedia({ colorScheme, reducedMotion: "reduce" });
      await page.setViewportSize({ width, height: 800 });
      const label = `${state}-${colorScheme}-${width}`;
      // These are for screen readers only, so clipped on purpose: the save lines, and the
      // colon between an event and its outcome.
      const unseen = state === "events" ? /^span is cut$/ : /^p#save-(failure|recovery) is cut$/;
      const wrong = (await flaws(page)).filter((flaw) => !unseen.test(flaw));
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

test("renames and deletes a theme in the console", async () => {
  test.setTimeout(420_000);
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const { clientId } = await setUp(admin, member);
  const discovered = await discoverIssuer(clientId);
  site.use(discovered.config);
  const found: string[] = [];
  const title = admin.locator("#theme-title");
  const remove = admin.locator("#theme-delete");
  const uses = admin.locator("#theme-uses");
  const typed = admin.locator("#delete-typed");
  const confirm = admin.locator("#delete-submit");

  /** The sign-in page of the application, and the address of its theme. */
  async function visit() {
    await member.context().clearCookies();
    await member.goto(`${CLIENT_ORIGIN}/`);
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
    await expect(member.getByLabel("Username")).toBeEnabled();
    return member.locator('link[href^="/theme-files/"]').first().getAttribute("href");
  }

  await test.step("a published theme of one's own, used by an application", async () => {
    await admin.goto(`${ORIGIN}/themes`);
    await openTheme(admin, "graphite");
    await expect(admin.locator("#theme-rename")).toBeHidden();
    await expect(remove).toBeHidden();
    await admin.locator("#duplicate").click();
    await admin.locator("#duplicate-name").fill(FIRST);
    await admin.locator("#duplicate-submit").click();
    await expect(title).toHaveText(FIRST);
    await expect(remove).toBeVisible();
    await inspect(admin, "never-published", found);
    await admin.locator("#publish").click();
    await expect(admin.locator("#theme-state")).toHaveText("Published");
    await assignTheme(admin, clientId, FIRST);
  });

  await test.step("a rename applies at once and leaves the sign-in page as it was", async () => {
    const before = await visit();
    await openTheme(admin, FIRST);
    await expect(remove).toBeHidden();
    await expect(uses).toHaveText(
      "Used by test-wiki. Give it another theme to delete this one.",
    );
    await inspect(admin, "in-use", found);

    await admin.locator("#theme-rename").focus();
    await admin.keyboard.press("Enter");
    const field = admin.locator("#rename-name");
    await expect(field).toHaveValue(FIRST);
    await expect(field).toBeFocused();
    await admin.keyboard.type("graphite");
    await admin.keyboard.press("Enter");
    await expect(admin.locator("#rename-error")).toHaveText("That name is taken.");
    await expect(field).toBeFocused();
    await inspect(admin, "rename-refused", found);
    await field.fill(NAME);
    await admin.keyboard.press("Enter");
    await expect(admin.locator("#theme-outcome")).toHaveText("Renamed.");
    await expect(title).toHaveText(NAME);
    await expect(title).toBeFocused();
    await expect(plate(admin, NAME)).toBeVisible();
    await expect(admin.locator(`#use-${clientId} option:checked`)).toHaveText(NAME);
    expect(await visit()).toBe(before);
  });

  await test.step("assigned while the dialog is open, it is refused", async () => {
    await assignTheme(admin, clientId, "nostromo");
    await openTheme(admin, NAME);
    await remove.click();
    await expect(typed).toBeFocused();
    const other = await admin.context().newPage();
    await assignTheme(other, clientId, NAME);
    await other.close();
    await typed.fill(NAME);
    await admin.keyboard.press("Enter");
    await expect(admin.locator("#theme-outcome")).toHaveText(
      "Something uses this theme, so it was not deleted.",
    );
    await expect(uses).toContainText("Used by test-wiki.");
    await expect(remove).toBeHidden();
    await expect(title).toBeFocused();
    await inspect(admin, "delete-refused", found);
  });

  await test.step("freed, it is deleted by keyboard, under an open sign-in page", async () => {
    // A page served now, whose theme files arrive only once they are gone.
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    await member.route("**/theme-files/**", async (route) => {
      await held;
      await route.continue();
    });
    await member.context().clearCookies();
    await member.goto(`${CLIENT_ORIGIN}/`);
    const asked = member.waitForRequest("**/theme-files/**");
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
    const style = (await asked).url();
    await assignTheme(admin, clientId, "nostromo");
    await openTheme(admin, NAME);
    await admin.locator("#theme-rename").focus();
    await tabTo(admin, remove);
    await admin.keyboard.press("Enter");
    await expect(typed).toBeFocused();
    for (const wrong of [NAME.toUpperCase(), `${NAME} `]) {
      await typed.fill(wrong);
      await expect(confirm).toBeDisabled();
      await admin.keyboard.press("Enter");
      await expect(admin.locator("#delete-dialog")).toBeVisible();
    }
    await admin.keyboard.press("Escape");
    await expect(remove).toBeFocused();
    await admin.keyboard.press("Enter");
    await expect(typed).toHaveValue("");
    await admin.keyboard.type(NAME);
    await expect(confirm).toBeEnabled();
    await inspect(admin, "delete-dialog", found);
    await typed.focus();
    await admin.keyboard.press("Enter");
    const status = admin.locator("#status");
    await expect(status).toHaveText("Theme deleted.");
    await expect(status).toBeFocused();
    await expect(plate(admin, NAME)).toHaveCount(0);
    await inspect(admin, "deleted", found);

    // The page served before still signs in, without the files of its theme.
    release();
    await expect(member.getByLabel("Username")).toBeEnabled();
    // Asked from the page: the browser reports a refused stylesheet only as aborted.
    expect(await member.evaluate((url) => fetch(url).then((r) => r.status), style)).toBe(404);
    await submitSignIn(member, MEMBER);
    await member.waitForURL((url) => url.origin === CLIENT_ORIGIN);
  });

  await test.step("its events keep the name, marked as deleted", async () => {
    await admin.goto(`${ORIGIN}/audit`);
    const events = admin.locator("#events");
    await expect(events.getByText("Theme renamed").first()).toBeVisible();
    await expect(events.getByText(`Theme: ${NAME} (deleted)`).first()).toBeVisible();
    await inspect(admin, "events", found);
  });

  expect(found, "hard to read or cut off").toEqual([]);
  await discovered.close();
});
