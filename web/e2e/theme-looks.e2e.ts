import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test, type Browser, type Page } from "@playwright/test";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";
import { env, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { assignTheme, flaws } from "./support/flaws";
import { discoverIssuer } from "./support/oidc-client";
import { MEMBER, newPage, removeMember, setUp, submitSignIn } from "./support/setup";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const OPTIONS = "**/api/v1/sign-in/options";
const SCHEMES = ["light", "dark"] as const;
type Scheme = (typeof SCHEMES)[number];
const SIZES = [
  [390, 800],
  [900, 1000],
  [1280, 800],
];
/** Only for overflow and overlap: nothing may be cut off in a small or low window. */
const SMALL = [
  [320, 800],
  [1280, 400],
];

let browser: Browser;
let close: () => Promise<void>;
let site: Awaited<ReturnType<typeof startClientSite>>;
/** A blank page to read pixels in: the policy of Kauth blocks `data:` images. */
let lab: Page;

test.beforeAll(async () => {
  site = await startClientSite(env("KAUTH_E2E_DIR"));
  ({ browser, close } = await launchChrome([site]));
  lab = await (await browser.newContext()).newPage();
});

test.afterAll(async () => {
  await close?.();
  await site?.close();
});

/** The scene paints in its own time: wait until two captures in a row are the same. */
async function settled(page: Page) {
  let last: Buffer = Buffer.alloc(0);
  for (let attempt = 0; attempt < 20; attempt += 1) {
    await page.waitForTimeout(120);
    const next = await page.screenshot({ fullPage: true, animations: "disabled" });
    if (next.equals(last)) return next;
    last = next;
  }
  throw new Error("the page does not stop changing");
}

/** Each text, the value of the field too, against the worst pixel behind it. */
async function unreadable(page: Page) {
  const texts = await page.evaluate(() => {
    const found: { name: string; colour: string; rects: number[][] }[] = [];
    const measure = document.createElement("canvas").getContext("2d")!;
    for (const element of document.querySelectorAll<HTMLElement>(".page *")) {
      if (!element.checkVisibility({ visibilityProperty: true })) continue;
      if (element.closest("noscript, svg, [aria-hidden=true]")) continue;
      const style = getComputedStyle(element);
      const rects: number[][] = [];
      if (element instanceof HTMLInputElement && element.value) {
        const box = element.getBoundingClientRect();
        measure.font = style.font;
        const left = box.x + parseFloat(style.borderLeftWidth) + parseFloat(style.paddingLeft);
        const size = parseFloat(style.fontSize);
        const width = measure.measureText(element.value).width;
        rects.push([left, box.y + (box.height - size) / 2, width, size]);
      }
      for (const node of element.childNodes) {
        if (node.nodeType !== 3 || !node.textContent!.trim()) continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        for (const r of range.getClientRects()) rects.push([r.x, r.y, r.width, r.height]);
      }
      if (!rects.length) continue;
      const name = `${element.tagName.toLowerCase()}${element.id && `#${element.id}`}`;
      found.push({ name, colour: style.color, rects });
    }
    // The text goes, what is behind it stays. `color` stays: the scene reads tokens through it.
    const hide = new CSSStyleSheet();
    hide.replaceSync(
      "* { -webkit-text-fill-color: transparent !important; transition: none !important;" +
        " text-decoration-color: transparent !important; caret-color: transparent !important }" +
        " .page h1 { background-image: none !important }",
    );
    document.adoptedStyleSheets = [hide];
    return found;
  });
  const behind = (await settled(page)).toString("base64");
  await page.evaluate(() => {
    document.adoptedStyleSheets = [];
  });
  return lab.evaluate(
    async ({ behind, texts }) => {
      const image = new Image();
      image.src = `data:image/png;base64,${behind}`;
      await image.decode();
      const context = new OffscreenCanvas(image.width, image.height).getContext("2d", {
        willReadFrequently: true,
      })!;
      const probe = new OffscreenCanvas(1, 1).getContext("2d", { willReadFrequently: true })!;
      const luminance = (rgb: ArrayLike<number>) => {
        const [r, g, b] = [0, 1, 2].map((i) => {
          const c = rgb[i]! / 255;
          return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
        });
        return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
      };
      context.drawImage(image, 0, 0);
      return texts.flatMap(({ name, colour, rects }) => {
        probe.clearRect(0, 0, 1, 1);
        probe.fillStyle = colour;
        probe.fillRect(0, 0, 1, 1);
        const ink = probe.getImageData(0, 0, 1, 1).data;
        // Poster's heading has no colour of its own; its two inks are checked apart.
        if (ink[3] === 0) return [];
        const text = luminance(ink);
        let worst = 21;
        for (const [x, y, w, h] of rects) {
          const width = Math.max(1, Math.floor(w!) - 2);
          const height = Math.max(1, Math.floor(h!) - 2);
          const { data } = context.getImageData(Math.ceil(x!) + 1, Math.ceil(y!) + 1, width, height);
          for (let i = 0; i < data.length; i += 4) {
            const back = luminance(data.subarray(i, i + 3));
            const ratio = (Math.max(text, back) + 0.05) / (Math.min(text, back) + 0.05);
            worst = Math.min(worst, ratio);
          }
        }
        return worst < 4.5 ? [`${name} contrast ${worst.toFixed(2)}`] : [];
      });
    },
    { behind, texts },
  );
}

/** Pixels that differ by more than 16 levels in any channel. */
function difference(a: Buffer, b: Buffer) {
  return lab.evaluate(
    async (images) => {
      const [first, second] = await Promise.all(
        images.map(async (base64) => {
          const image = new Image();
          image.src = `data:image/png;base64,${base64}`;
          await image.decode();
          const context = new OffscreenCanvas(image.width, image.height).getContext("2d")!;
          context.drawImage(image, 0, 0);
          return context.getImageData(0, 0, image.width, image.height);
        }),
      );
      if (first!.width !== second!.width || first!.height !== second!.height) return Infinity;
      let pixels = 0;
      for (let i = 0; i < first!.data.length; i += 4) {
        const far = [0, 1, 2].some((c) => Math.abs(first!.data[i + c]! - second!.data[i + c]!) > 16);
        if (far) pixels += 1;
      }
      return pixels;
    },
    [a.toString("base64"), b.toString("base64")],
  );
}

/** Poster's heading is a gradient of two inks, which change where the blue field starts. */
async function posterInks(page: Page) {
  const [bg, ink, blue] = await page.evaluate(() => {
    const probe = document.createElement("i");
    document.querySelector(".page")!.append(probe);
    const context = new OffscreenCanvas(1, 1).getContext("2d")!;
    const colours = ["bg", "ink", "blue"].map((name) => {
      probe.style.color = `var(--${name})`;
      context.fillStyle = getComputedStyle(probe).color;
      context.fillRect(0, 0, 1, 1);
      return [...context.getImageData(0, 0, 1, 1).data.slice(0, 3)];
    });
    probe.remove();
    return colours;
  });
  const luminance = (rgb: number[]) => {
    const [r, g, b] = rgb.map((v) => {
      const c = v / 255;
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
  };
  const ratio = (a: number[], b: number[]) => {
    const [low, high] = [luminance(a), luminance(b)].sort((x, y) => x - y);
    return (high! + 0.05) / (low! + 0.05);
  };
  return [ratio(ink!, bg!), ratio(bg!, blue!)];
}

async function capture(page: Page, scheme: Scheme, [width, height]: number[]) {
  await page.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
  await page.setViewportSize({ width: width!, height: height! });
  // A full-page capture of a window that scrolls resizes the frame of the scene while it is taken.
  const full = await page.evaluate(() => document.documentElement.scrollHeight);
  if (full > height!) await page.setViewportSize({ width: width!, height: full });
  return settled(page);
}

/** Writes a capture as a proof, only when a folder was asked for. */
function keep(shot: Buffer, file: string) {
  const dir = process.env.KAUTH_E2E_PROOFS;
  if (dir) writeFileSync(join(dir, file), shot);
}

/** Cut off, overlapping or hard to read, in every size and scheme. */
async function look(page: Page, theme: string, state: string, found: string[]) {
  for (const scheme of SCHEMES) {
    for (const size of [...SIZES, ...SMALL]) {
      const shot = await capture(page, scheme, size);
      const label = `${theme}-${state}-${scheme}-${size.join("x")}`;
      const wrong = (await flaws(page)).filter((flaw) => !/ contrast [\d.]+$/.test(flaw));
      const sideways = await page.evaluate(
        () => document.documentElement.scrollWidth > innerWidth,
      );
      if (sideways) wrong.push("the page scrolls sideways");
      if (SIZES.includes(size)) {
        wrong.push(...(await unreadable(page)));
        if (theme === "poster") {
          const inks = await posterInks(page);
          if (inks.some((ratio) => ratio < 4.5)) wrong.push(`heading inks ${inks.join(" ")}`);
        }
      }
      // Phone and desktop of every state; the other sizes of the form only.
      const usual = ["390x800", "1280x800"].includes(size.join("x"));
      if (usual || state === "form") keep(shot, `${label}.png`);
      found.push(...wrong.map((flaw) => `${label}: ${flaw}`));
    }
  }
}

test("shows the built-in themes, and Nostromo as today's page", async () => {
  test.setTimeout(600_000);
  const admin = await newPage(browser);
  const context = await browser.newContext();
  const member = await context.newPage();
  const authenticator = await addVirtualAuthenticator(member, { hasResidentKey: false });
  const { memberId, groupId, clientId } = await setUp(admin, member);
  const discovered = await discoverIssuer(clientId);
  site.use(discovered.config);

  const outside: string[] = [];
  member.on("request", (request) => {
    const url = new URL(request.url());
    const leaving = url.origin === CLIENT_ORIGIN;
    // `blob:` is the worker of the scene, made and kept inside its own document.
    const local = url.protocol === "data:" || url.protocol === "blob:";
    if (url.origin !== ORIGIN && !leaving && !local) outside.push(url.href);
  });
  const status = member.locator("#status");
  const field = member.getByLabel("Username");
  const back = member.getByRole("link", { name: "Return to the application" });
  const blur = () => member.evaluate(() => (document.activeElement as HTMLElement).blur());

  async function visit() {
    await context.clearCookies();
    await member.goto(`${CLIENT_ORIGIN}/`);
    await member.getByRole("link", { name: "Sign in", exact: true }).click();
  }
  async function ready(scene: boolean) {
    await member.evaluate(() => document.fonts.ready.then(() => undefined));
    if (scene) await expect(member.locator("#scene")).toHaveAttribute("data-ready", "");
  }
  /** Form, working, failed and cancelled, on one visit. */
  async function tour(scene: boolean, see: (state: string) => Promise<void>) {
    await visit();
    await expect(field).toBeEnabled();
    await ready(scene);
    await blur();
    await see("form");
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    await member.route(OPTIONS, async (route) => {
      await held;
      await route.fulfill({ status: 503, json: { error: "unavailable" } });
    });
    await submitSignIn(member, MEMBER);
    await expect(field).toBeDisabled();
    await blur();
    await see("working");
    release();
    await expect(status).toHaveText(SIGN_IN_MESSAGES.unavailable);
    await blur();
    await see("failed");
    await member.unroute(OPTIONS);
    await authenticator.setUserVerified(false);
    await submitSignIn(member, MEMBER);
    await expect(status).toHaveText(SIGN_IN_MESSAGES.cancelled);
    await blur();
    await see("cancelled");
    await authenticator.setUserVerified(true);
  }
  async function denied(scene: boolean, see: (state: string) => Promise<void>) {
    await visit();
    await submitSignIn(member, MEMBER);
    await expect(back).toBeVisible();
    await ready(scene);
    await blur();
    await see("denied");
  }

  // Nostromo's files, shown through Ridge, whose layout is the same.
  const file = (name: string) => readFileSync(join("..", "themes", "nostromo", name));
  const swapped = async (on: boolean) => {
    const styles = "**/theme-files/*/theme.css";
    const scenes = "**/theme-files/*/scene";
    if (!on) {
      await member.unroute(styles);
      return member.unroute(scenes);
    }
    await member.route(styles, (route) =>
      route.fulfill({ contentType: "text/css", body: file("theme.css") }),
    );
    await member.route(scenes, async (route) => {
      // From the service itself: `route.fetch` does not use Chrome's host rules.
      const path = new URL(route.request().url()).pathname;
      const real = await fetch(`http://127.0.0.1:${env("KAUTH_E2E_PORT")}${path}`);
      const code = file("scene.js").toString("base64");
      const body = (await real.text()).replace(
        /<template>[^<]*<\/template>/,
        `<template>${code}</template>`,
      );
      const headers = Object.fromEntries(real.headers);
      delete headers["content-length"];
      await route.fulfill({ status: real.status, headers, body });
    });
  };
  const shots = { files: new Map<string, Buffer>(), today: new Map<string, Buffer>() };
  const collect = (kind: keyof typeof shots) => async (state: string) => {
    for (const scheme of SCHEMES) {
      for (const size of SIZES) {
        const label = `${state}-${scheme}-${size.join("x")}`;
        const shot = await capture(member, scheme, size);
        shots[kind].set(label, shot);
        const usual = scheme === "light" && size[0] === 1280 && state !== "cancelled";
        if (usual) keep(shot, `nostromo-${kind}-${label}.png`);
      }
    }
  };

  // Both pixel checks can fail: invisible text is found, and two themes are far apart.
  await assignTheme(admin, clientId, "poster");
  await visit();
  await ready(false);
  const poster = await settled(member);
  await assignTheme(admin, clientId, "orchard");
  await visit();
  await member.route(OPTIONS, (route) => route.fulfill({ status: 503, json: {} }));
  await submitSignIn(member, MEMBER);
  await expect(status).toHaveText(SIGN_IN_MESSAGES.unavailable);
  await status.evaluate((e) => (e.style.color = "var(--tile)"));
  expect(await unreadable(member)).toEqual([expect.stringContaining("p#status contrast 1.")]);
  await member.unroute(OPTIONS);
  expect(await difference(poster, await settled(member))).toBeGreaterThan(50);

  const found: string[] = [];
  const themes = ["poster", "orchard", "ridge"];
  for (const theme of themes) {
    await assignTheme(admin, clientId, theme);
    await tour(theme === "ridge", (state) => look(member, theme, state, found));
  }
  // Ridge is still assigned.
  await swapped(true);
  await tour(true, collect("files"));
  await swapped(false);
  await assignTheme(admin, clientId, "nostromo");
  await tour(false, collect("today"));
  await expect(member.locator("meta[name=kauth-scene]")).toHaveCount(0);

  await removeMember(admin, groupId, memberId);
  await denied(false, collect("today"));
  await assignTheme(admin, clientId, "ridge");
  await swapped(true);
  await denied(true, collect("files"));
  await swapped(false);
  for (const theme of themes) {
    await assignTheme(admin, clientId, theme);
    await denied(theme === "ridge", (state) => look(member, theme, state, found));
  }

  const apart: string[] = [];
  for (const [label, today] of shots.today) {
    const pixels = await difference(shots.files.get(label)!, today);
    console.log(`nostromo ${label}: ${pixels} pixels apart`);
    if (pixels > 50) apart.push(`${label}: ${pixels}`);
  }
  expect(shots.today.size).toBe(shots.files.size);
  expect(shots.today.size).toBe(5 * SCHEMES.length * SIZES.length);
  expect.soft(outside, "requests that left Kauth").toEqual([]);
  expect.soft(found, "hard to read or cut off").toEqual([]);
  expect.soft(apart, "Nostromo differs from today's page").toEqual([]);
  await discovered.close();
});
