import { readFileSync } from "node:fs";
import { expect, test, type Browser, type Locator, type Page } from "@playwright/test";
import { env, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { assignTheme, flaws, proof } from "./support/flaws";
import { discoverIssuer } from "./support/oidc-client";
import { newPage, setUp } from "./support/setup";

const THEME = "test-harbor";
const KEYBOARD = "test-keyboard-upload";
const LONG = `${"test-long-name-".repeat(3)}.png`;

type Upload = { name: string; mimeType: string; buffer: Buffer };
const upload = (name: string, content: string | Buffer): Upload => ({
  name,
  mimeType: "application/octet-stream",
  buffer: Buffer.from(content),
});

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);
// Relative to `web/`, where Playwright runs.
const font = () => upload("test-face.woff2", readFileSync("../themes/graphite/host-grotesk.woff2"));
const logo = () => upload("logo.png", PNG);
const svg = (body: string, declaration = "") =>
  `${declaration}<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"` +
  ` onload="document.documentElement.setAttribute('data-ran', 'onload')">${body}</svg>`;
const HOSTILE = svg(
  '<script>console.log("SVG-RAN"); document.documentElement.setAttribute("data-ran", "script")</script>' +
    '<foreignObject width="40" height="40"><img xmlns="http://www.w3.org/1999/xhtml" src="x" ' +
    "onerror=\"console.log('SVG-RAN')\" /></foreignObject>",
);
const ENCODED = svg("<text y='20'>é</text>", '<?xml version="1.0" encoding="Shift_JIS"?>');
const ELSEWHERE = svg('\n<a href="https://evil.invalid/"><rect width="9" height="9"/></a>\n');

const LAYOUT =
  '<p class="mark">Kauth</p>\n<img src="logo.png" alt="Test logo">\n' +
  '<img src="art.svg" alt="Test art">\n<main>{{sign-in}}</main>\n';
const STYLE =
  '@font-face { font-family: "test-face"; src: url("test-face.woff2"); }\n' +
  '.page { --font: "test-face", sans-serif; }\n';
const theme = () => [
  upload("login.html", LAYOUT),
  upload("theme.css", STYLE),
  upload("theme.json", JSON.stringify({ name: THEME, tokens: { radius: 6 } })),
  font(),
  logo(),
  upload("art.svg", HOSTILE),
];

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

async function chooseByKeyboard(page: Page, files: Upload[]) {
  const chooser = page.waitForEvent("filechooser");
  await page.keyboard.press("Enter");
  await (await chooser).setFiles(files);
}

test("uploads a theme with its font and images, and changes them", async () => {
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
  const logs: string[] = [];
  for (const page of [admin, member]) page.on("console", (line) => logs.push(line.text()));
  const found: string[] = [];
  const publishButton = admin.locator("#publish");
  const report = admin.locator("#upload-report");
  const outcome = admin.locator("#theme-outcome");
  const add = (...files: Upload[]) => admin.locator("#files-input").setInputFiles(files);
  const remove = (name: string) => admin.getByRole("button", { name: `Remove ${name}` });
  const publish = async () => {
    await publishButton.click();
    await expect(admin.locator("#theme-state")).toHaveText("Published");
  };
  async function visit() {
    await context.clearCookies();
    await member.goto(`${CLIENT_ORIGIN}/`);
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
    await expect(member.getByLabel("Username")).toBeEnabled();
  }

  await test.step("a theme made outside is uploaded, published and shown", async () => {
    await admin.goto(`${ORIGIN}/themes`);
    await admin.getByRole("button", { name: "Upload theme" }).click();
    await admin.locator("#upload-files").setInputFiles(theme());
    await expect(admin.locator("#upload-name")).toHaveValue(THEME);
    await inspect(admin, "upload", found);
    await admin.getByRole("button", { name: "Create draft" }).click();
    await expect(outcome).toHaveText("Draft created with 6 files.");
    await expect(admin.locator("#theme-title")).toBeFocused();
    await expect(report).toBeHidden();
    await publish();
    await assignTheme(admin, clientId, THEME);
    await visit();
    await expect
      .poll(() =>
        member.evaluate(() =>
          [...document.fonts].some((f) => f.family.includes("test-face") && f.status === "loaded"),
        ),
      )
      .toBe(true);
    for (const name of ["Test logo", "Test art"]) {
      await expect(member.getByAltText(name)).not.toHaveJSProperty("naturalWidth", 0);
    }
    await proof(member, "sign-in.png");
  });

  await test.step("an SVG runs nothing and reads no cookie, in the page or opened", async () => {
    const address = await member.getByAltText("Test art").getAttribute("src");
    const art = await context.newPage();
    art.on("console", (line) => logs.push(line.text()));
    const answer = await art.goto(new URL(address!, member.url()).href);
    expect(answer!.headers()["content-type"]).toBe("image/svg+xml; charset=utf-8");
    await art.waitForLoadState("load");
    expect(await art.evaluate(() => document.documentElement.getAttribute("data-ran"))).toBeNull();
    const cookie = await art.evaluate(() => {
      try {
        return document.cookie;
      } catch {
        return "refused";
      }
    });
    // The sandbox of the file, without which an empty jar would also pass.
    expect(cookie).toBe("refused");
    await art.close();
    expect(logs).not.toContain("SVG-RAN");
  });

  await test.step("two bad files are named, and the good one goes in", async () => {
    await admin.goto(`${ORIGIN}/themes`);
    await admin.locator("#themes button").filter({ hasText: THEME }).click();
    await expect(admin.locator("#theme-title")).toBeFocused();
    const fetched: string[] = [];
    // The console itself: the frame of the preview loads them, and can be left off.
    admin.on("request", (request) => {
      const own = request.frame() === admin.mainFrame();
      if (own && request.url().includes("/theme-files/")) fetched.push(request.url());
    });
    await admin.getByRole("tab", { name: "Files" }).click();
    await expect(admin.locator("#files-count")).toContainText("6 of 20 files");
    await add(upload("photo.gif", "GIF89a"), upload("fake.png", "text"), upload(LONG, PNG));
    await expect(report.locator("h3")).toHaveText("1 of 3 files uploaded. These were not:");
    await expect(report).toBeFocused();
    await expect(report.locator("li")).toHaveText([
      "photo.gif: only WOFF2, PNG, JPEG, WebP and SVG, with the extension in lower case.",
      "fake.png: its content is not what its name says, or is not allowed.",
    ]);
    await expect(remove(LONG)).toBeVisible();
    await inspect(admin, "partial", found);
    expect(fetched).toEqual([]);
  });

  await test.step("a file in use is removed, the fault is followed, and it returns", async () => {
    await remove("logo.png").click();
    await expect(admin.locator("#confirm-note")).toHaveText(
      "Publishing stops if login.html or theme.css still names it.",
    );
    await inspect(admin, "remove", found);
    await admin.locator("#confirm-yes").click();
    await expect(outcome).toHaveText("Removed logo.png.");
    await expect(remove("test-face.woff2")).toBeFocused();
    await publishButton.click();
    await expect(admin.locator("#faults")).toBeFocused();
    const fault = admin.locator("#fault-list").getByRole("button", {
      name: "login.html, line 2: names logo.png, which the theme does not have.",
    });
    await fault.click();
    await expect(admin.locator("#code-0")).toBeFocused();
    await admin.getByRole("tab", { name: "Files" }).click();
    await add(logo());
    await expect(outcome).toHaveText("Added 1 file.");
    await publish();
  });

  await test.step("an address in an SVG stops the publication and leads to its row", async () => {
    await add(upload("elsewhere.svg", ELSEWHERE), upload("encoded.svg", ENCODED));
    await expect(outcome).toHaveText("Added 2 files.");
    await publishButton.click();
    await expect(admin.locator("#faults")).toBeFocused();
    await admin.getByRole("tab", { name: "login.html" }).click();
    await admin.getByRole("button", { name: /^elsewhere\.svg, line 2:/ }).click();
    await expect(admin.locator("#panel-3")).toBeVisible();
    await expect(remove("elsewhere.svg")).toBeFocused();
    await inspect(admin, "svg-fault", found);
    await remove("elsewhere.svg").click();
    await admin.locator("#confirm-yes").click();
    await expect(outcome).toHaveText("Removed elsewhere.svg.");
    await publish();
  });

  await test.step("an SVG that declares another encoding is read as UTF-8", async () => {
    await visit();
    const address = await member.getByAltText("Test art").getAttribute("src");
    const page = await context.newPage();
    await page.goto(new URL(address!.replace("art.svg", "encoded.svg"), member.url()).href);
    expect(await page.evaluate(() => document.querySelector("text")!.textContent)).toBe("é");
    await page.close();
  });

  await test.step("the keyboard alone uploads, adds and removes", async () => {
    await admin.goto(`${ORIGIN}/themes`);
    const open = admin.getByRole("button", { name: "Upload theme" });
    await expect(open).toBeVisible();
    await tabTo(admin, open);
    await admin.keyboard.press("Enter");
    await tabTo(admin, admin.locator("#upload-files"));
    await chooseByKeyboard(admin, [font(), logo()]);
    await tabTo(admin, admin.locator("#upload-name"));
    await admin.keyboard.type(KEYBOARD);
    await admin.keyboard.press("Enter");
    await expect(outcome).toHaveText("Draft created with 2 files.");
    await expect(admin.locator("#theme-title")).toBeFocused();
    await tabTo(admin, admin.locator("#tab-basics"));
    await admin.keyboard.press("End");
    await expect(admin.locator("#tab-3")).toBeFocused();
    await tabTo(admin, remove("logo.png"));
    await admin.keyboard.press("Enter");
    await expect(admin.getByRole("button", { name: "Cancel" })).toBeFocused();
    await admin.keyboard.press("Tab");
    await admin.keyboard.press("Enter");
    await expect(remove("test-face.woff2")).toBeFocused();
    await tabTo(admin, admin.locator("#files-input"));
    await chooseByKeyboard(admin, [logo()]);
    await expect(outcome).toHaveText("Added 1 file.");
    await inspect(admin, "files", found);
  });

  await test.step("a built-in theme only shows its files", async () => {
    await admin.locator("#themes button").filter({ hasText: "graphite" }).click();
    await expect(admin.locator("#theme-title")).toHaveText("graphite");
    await admin.getByRole("tab", { name: "Files" }).click();
    await expect(admin.locator("#file-list li")).toHaveCount(1);
    await expect(admin.locator("#add-files")).toBeHidden();
    await expect(admin.locator("#file-list button")).toHaveCount(0);
  });

  expect(found, "hard to read or cut off").toEqual([]);
  await discovered.close();
});
