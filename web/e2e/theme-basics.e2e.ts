import { expect, test, type Browser, type Frame, type Locator, type Page } from "@playwright/test";
import { env, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { assignTheme, flaws, proof } from "./support/flaws";
import { discoverIssuer } from "./support/oidc-client";
import { newPage, setUp } from "./support/setup";

const COPY = "test-basics-copy";
const SAVED = "All changes saved";
const NAMES = ["bg", "ink", "accent", "accent-ink", "field"] as const;
const SCHEMES = ["light", "dark"] as const;
type Scheme = (typeof SCHEMES)[number];
const CHOSEN: Record<Scheme, string[]> = {
  light: ["#f1e2d3", "#101820", "#0b5d1e", "#fefefe", "#e0d0c0"],
  dark: ["#0a0f1e", "#f5f0e6", "#f2c14e", "#1a1206", "#1c2333"],
};
/** Of a layer and `!important`, the strongest a theme can write. */
const STUBBORN = `
@layer mine { .page { --bg: #ff0000 !important; --accent: #ff0000 !important; --radius: 20px !important; } }
.page { --ink: #ff00ff !important; --field: #00ff00 !important; }
`;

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
  await expect(page.locator("#panel-basics")).toBeVisible();
}

const saved = (page: Page) => expect(page.locator("#save-line")).toHaveText(SAVED);
const input = (page: Page, scheme: Scheme, name: string) =>
  page.locator(`#colour-${scheme}-${name}`);
const state = (page: Page, scheme: Scheme, name: string) =>
  page.locator(`#state-${scheme}-${name}`);

/** The five colours and the radius of `.page`, as the console should hear them. */
const resolved = (target: Page | Frame, scheme?: Scheme) =>
  target.evaluate((scheme) => {
    const root = document.documentElement;
    const before = root.style.colorScheme;
    if (scheme) root.style.colorScheme = scheme;
    const page = document.querySelector(".page")!;
    const probe = page.appendChild(document.createElement("i"));
    probe.style.transition = "none";
    probe.style.borderRadius = "var(--radius)";
    const pen = document.createElement("canvas").getContext("2d")!;
    const colour = (...names: string[]) => {
      pen.fillStyle = "#fff";
      pen.fillRect(0, 0, 1, 1);
      for (const name of names) {
        probe.style.color = `var(--${name})`;
        pen.fillStyle = getComputedStyle(probe).color;
        pen.fillRect(0, 0, 1, 1);
      }
      const pixel = [...pen.getImageData(0, 0, 1, 1).data.slice(0, 3)];
      return `#${pixel.map((part) => part.toString(16).padStart(2, "0")).join("")}`;
    };
    const found = {
      colours: [
        colour("bg"),
        colour("bg", "ink"),
        colour("bg", "accent"),
        colour("bg", "accent", "accent-ink"),
        colour("bg", "field"),
      ],
      radius: Math.round(parseFloat(getComputedStyle(probe).borderTopLeftRadius)),
    };
    probe.remove();
    root.style.colorScheme = before;
    return found;
  }, scheme);

const shown = async (admin: Page, scheme: Scheme) =>
  Promise.all(NAMES.map((name) => input(admin, scheme, name).inputValue()));

async function frameOf(admin: Page): Promise<Frame> {
  const handle = await admin.locator("#preview-frame").elementHandle();
  return (await handle!.contentFrame())!;
}

/** The preview once `check` holds for it: a save loads a new document. */
async function inPreview(admin: Page, scheme: Scheme, colours: string[], radius?: number) {
  await expect
    .poll(async () => {
      try {
        const found = await resolved(await frameOf(admin), scheme);
        return radius === undefined ? found.colours : [...found.colours, found.radius];
      } catch {
        return "loading";
      }
    })
    .toEqual(radius === undefined ? colours : [...colours, radius]);
}

/** Until no preview is waiting to prove that the page stays responsive: then it may be left. */
const settled = (page: Page) =>
  expect
    .poll(() =>
      page.evaluate(() =>
        Object.keys(sessionStorage).some((key) => key.startsWith("kauth-preview-unsettled:")),
      ),
    )
    .toBe(false);

const heard = (admin: Page) => expect(state(admin, "dark", "field")).not.toHaveText("Not read yet");

async function firstValues(admin: Page) {
  for (const name of ["nostromo", "graphite", "poster", "orchard", "ridge"]) {
    await openTheme(admin, name);
    await heard(admin);
    await settled(admin);
    let radius = 0;
    for (const scheme of SCHEMES) {
      const found = await resolved(await frameOf(admin), scheme);
      radius = found.radius;
      await expect.poll(() => shown(admin, scheme), { message: name }).toEqual(found.colours);
    }
    await expect(input(admin, "light", "bg")).toBeDisabled();
    await expect(admin.locator("#radius")).toBeDisabled();
    await expect(admin.locator("#contrast")).toHaveText("");
    if (radius > 24) {
      await expect(admin.locator("#radius")).toHaveValue("");
      await expect(admin.locator("#radius-state")).toHaveText(`From theme.css: ${radius} px`);
    } else await expect(admin.locator("#radius")).toHaveValue(String(radius));
  }
}

/** The sign-in page of the application, signed out. */
async function signInPage(member: Page, scheme: Scheme) {
  await member.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
  await member.context().clearCookies();
  await member.goto(`${CLIENT_ORIGIN}/`);
  await member.getByRole("link", { name: "Sign in", exact: true }).click();
  await expect(member.getByLabel("Username")).toBeEnabled();
  await member.evaluate(() => localStorage.removeItem("kauth-scheme"));
  await member.reload();
  await expect(member.getByLabel("Username")).toBeEnabled();
}

async function publish(admin: Page) {
  await admin.locator("#publish").click();
  await expect(admin.locator("#theme-outcome")).toContainText("Published.");
}

async function pick(admin: Page, scheme: Scheme, name: string, colour: string) {
  await input(admin, scheme, name).fill(colour);
  await expect(state(admin, scheme, name)).toHaveText(colour);
}

/** With the system's scheme and with the button's, both of them. */
async function onTheRealPage(member: Page, colours: Record<Scheme, string[]>, radius: number) {
  for (const system of SCHEMES) {
    await signInPage(member, system);
    expect(await resolved(member), `system ${system}`).toEqual({ colours: colours[system], radius });
    await member.locator("#scheme").click();
    const other = system === "light" ? "dark" : "light";
    await expect
      .poll(() => resolved(member), { message: `button ${other}` })
      .toEqual({ colours: colours[other], radius });
  }
}

async function everyColour(admin: Page, member: Page, own: Record<Scheme, string[]>) {
  for (const scheme of SCHEMES) {
    for (const [index, name] of NAMES.entries()) {
      await pick(admin, scheme, name, CHOSEN[scheme][index]);
    }
  }
  await admin.locator("#radius").fill("6");
  await saved(admin);
  for (const scheme of SCHEMES) {
    await admin.locator("#preview-scheme").selectOption(scheme);
    await inPreview(admin, scheme, CHOSEN[scheme], 6);
  }
  await onTheRealPage(member, own, 20);
  await publish(admin);
  await onTheRealPage(member, CHOSEN, 6);
}

async function oneSideAndClear(admin: Page, member: Page, own: Record<Scheme, string[]>) {
  for (const scheme of SCHEMES) {
    for (const name of NAMES) {
      if (scheme === "light" && name === "accent") continue;
      await admin.locator(`#clear-${scheme}-${name}`).click();
      await expect(input(admin, scheme, name)).toBeFocused();
    }
  }
  await admin.locator("#radius-clear").click();
  await saved(admin);
  const light = own.light.map((colour, at) => (at === 2 ? CHOSEN.light[2] : colour));
  for (const scheme of SCHEMES) {
    await inPreview(admin, scheme, scheme === "light" ? light : own.dark, 20);
  }
  // Cleared controls show what the theme says again.
  await expect(state(admin, "dark", "accent")).toHaveText("From theme.css");
  await expect(input(admin, "dark", "accent")).toHaveValue(own.dark[2]);
  await expect(admin.locator("#radius")).toHaveValue("20");
  await publish(admin);
  await onTheRealPage(member, { light, dark: own.dark }, 20);
  await admin.locator("#clear-light-accent").click();
  await saved(admin);
  await publish(admin);
  await onTheRealPage(member, own, 20);
}

async function warns(admin: Page) {
  const warning = admin.locator("#contrast");
  // The red button of the stubborn style is low with its white text in light.
  await expect(warning).toContainText("3.8 in light");
  for (const scheme of SCHEMES) {
    await pick(admin, scheme, "accent", "#000000");
    await pick(admin, scheme, "accent-ink", "#ffffff");
  }
  await expect(warning).toHaveText("");
  for (const scheme of SCHEMES) {
    await pick(admin, scheme, "accent", "#777777");
    await pick(admin, scheme, "accent-ink", "#ffffff");
    const numbers = scheme === "light" ? /4\.4 in light, \d/ : /light, 4\.4 in dark/;
    await expect(warning).toHaveText(numbers);
    await saved(admin);
    await publish(admin);
    await proof(admin, `warning-${scheme}.png`);
    await pick(admin, scheme, "accent", "#000000");
    await expect(warning).toHaveText("");
  }
}

async function keyboard(admin: Page) {
  const tab = admin.locator("#tab-basics");
  await tab.focus();
  await admin.keyboard.press("ArrowRight");
  await expect(admin.locator("#tab-0")).toBeFocused();
  await admin.keyboard.press("ArrowLeft");
  await expect(tab).toBeFocused();
  const reach = async (target: Locator) => {
    for (let presses = 0; presses < 40; presses += 1) {
      await admin.keyboard.press("Tab");
      if (await target.evaluate((element) => element === document.activeElement)) return;
    }
    throw new Error("Tab never reaches the control");
  };
  await reach(input(admin, "light", "bg"));
  await proof(admin, "focus-colour.png");
  await reach(admin.locator("#clear-light-accent"));
  await admin.keyboard.press("Enter");
  await expect(input(admin, "light", "accent")).toBeFocused();
  await reach(admin.locator("#radius"));
  await admin.keyboard.type("99");
  await expect(admin.locator("#radius-error")).toHaveText("Use 0 to 24.");
  await expect(admin.locator("#radius")).toHaveAttribute("aria-invalid", "true");
  await proof(admin, "radius-refused.png");
}

async function screenshots(admin: Page) {
  for (const [width, scheme] of [
    [1280, "light"],
    [1280, "dark"],
    [390, "light"],
    [390, "dark"],
  ] as const) {
    await admin.setViewportSize({ width, height: 900 });
    await admin.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
    await admin.waitForTimeout(500);
    const wrong = (await flaws(admin)).filter(
      (flaw) => !/^p#(save-(failure|recovery)|radius-error) is cut$/.test(flaw),
    );
    expect(wrong, `${width} ${scheme}`).toEqual([]);
    expect(
      await admin.evaluate(
        () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
      ),
    ).toBe(false);
    await proof(admin, `console-${width}-${scheme}.png`);
    const dir = process.env.KAUTH_E2E_PROOFS;
    const panel = admin.locator("#panel-basics");
    if (dir) await panel.screenshot({ path: `${dir}/panel-${width}-${scheme}.png` });
  }
  await admin.setViewportSize({ width: 1280, height: 800 });
  await admin.emulateMedia({ colorScheme: "light" });
}

/** What the scene, and a preview whose script was replaced, post is not taken. */
async function hostile(admin: Page) {
  const values = () => admin.locator("#panel-basics input").evaluateAll((all) =>
    (all as HTMLInputElement[]).map((each) => each.value),
  );
  const scheme = Object.fromEntries(NAMES.map((name) => [name, "#010203"]));
  const forged = { light: scheme, dark: scheme, radius: 3 };
  await admin.evaluate(() => {
    const got: unknown[] = [];
    Object.assign(window, { got });
    addEventListener("message", (event) => got.push(event.data));
  });
  const got = (text: string) =>
    admin.evaluate(
      (text) => (window as unknown as { got: unknown[] }).got.filter((data) => JSON.stringify(data).includes(text)).length,
      text,
    );

  // The theme's code runs in a worker that cannot post here: the scene's document stands for it.
  await admin.locator("#tab-2").click();
  await admin.locator("#code-2").fill("onmessage = () => {};\n");
  await saved(admin);
  const scene = () => admin.frames().find((frame) => /\/theme-files\/[^/]+\/scene$/.test(frame.url()));
  await expect.poll(() => scene()?.url() ?? "").toContain("/scene");
  await admin.locator("#tab-basics").click();
  await heard(admin);
  await scene()!.evaluate((data) => parent.parent.postMessage(data, "*"), forged);
  await expect.poll(() => got("#010203")).toBe(1);
  expect(await values()).not.toContain("#010203");
  // Once for each document: another look is only a change of the fragment.
  const once = await got('"radius":20');
  expect(once).toBeGreaterThan(0);
  await admin.locator("#preview-state").selectOption("cancelled");
  await admin.waitForTimeout(1000);
  expect(await got('"radius":20')).toBe(once);

  const wrong = { ...forged, light: { ...scheme, bg: "url(//test.invalid)" } };
  await admin.route(/\/assets\/login-preview-[^/]+\.js$/, async (route) => {
    const path = new URL(route.request().url()).pathname;
    const answer = await fetch(`http://127.0.0.1:${env("KAUTH_E2E_PORT")}${path}`);
    const headers = Object.fromEntries(answer.headers);
    delete headers["content-length"];
    const body = `parent.postMessage(${JSON.stringify(wrong)}, "*");`;
    await route.fulfill({ status: answer.status, headers, body });
  });
  await settled(admin);
  await admin.goto(`${ORIGIN}/themes`);
  await admin.evaluate(() => {
    const got: unknown[] = [];
    Object.assign(window, { got });
    addEventListener("message", (event) => got.push(event.data));
  });
  await openTheme(admin, COPY);
  await expect.poll(() => got("test.invalid")).toBeGreaterThan(0);
  await expect(state(admin, "light", "ink")).toHaveText("Not read yet");
  expect(await values()).not.toContain("#010203");
}

test("changes colours and corners without code", async () => {
  test.setTimeout(600_000);
  const admin = await newPage(browser);
  const member = await newPage(browser);
  const setup = await setUp(admin, member);
  site.use((await discoverIssuer(setup.clientId)).config);
  await admin.setViewportSize({ width: 1280, height: 800 });
  await admin.goto(`${ORIGIN}/themes`);

  await test.step("first values of the built-in themes", () => firstValues(admin));

  await openTheme(admin, "graphite");
  await admin.locator("#duplicate").click();
  await admin.locator("#duplicate-name").fill(COPY);
  await admin.locator("#duplicate-submit").click();
  await expect(admin.locator("#theme-title")).toHaveText(COPY);
  await admin.locator("#tab-1").click();
  const style = await admin.locator("#code-1").inputValue();
  await admin.locator("#code-1").fill(style + STUBBORN);
  await saved(admin);
  await publish(admin);
  await settled(admin);
  await assignTheme(admin, setup.clientId, COPY);
  await openTheme(admin, COPY);
  await heard(admin);
  const own = {} as Record<Scheme, string[]>;
  for (const scheme of SCHEMES) {
    await signInPage(member, scheme);
    own[scheme] = (await resolved(member)).colours;
    await expect.poll(() => shown(admin, scheme)).toEqual(own[scheme]);
  }

  await test.step("every colour and the radius", () => everyColour(admin, member, own));
  await test.step("one side, and clearing", () => oneSideAndClear(admin, member, own));
  await test.step("the warning", () => warns(admin));
  await test.step("keyboard", () => keyboard(admin));
  await test.step("wide and narrow, light and dark", () => screenshots(admin));
  await test.step("hostile messages", () => hostile(admin));
});
