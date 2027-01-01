import { readFileSync } from "node:fs";
import { join } from "node:path";
import { chromium, expect, test, type Browser, type Page } from "@playwright/test";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";
import { env, HOST, launchChrome, ORIGIN } from "./support/browser";
import { CLIENT_ORIGIN, startClientSite } from "./support/client-site";
import { assignTheme, proof } from "./support/flaws";
import { startHttpsProxy } from "./support/https-proxy";
import { discoverIssuer } from "./support/oidc-client";
import { MEMBER, newPage, setUp, submitSignIn } from "./support/setup";
import { addVirtualAuthenticator } from "./support/virtual-authenticator";

const OPTIONS = "**/api/v1/sign-in/options";
const SCENES = "**/theme-files/*/scene";

/** Logs `MARK` before anything else, so that a case cannot pass because its code never ran. */
const hostile = (code: string) => `console.log("MARK");\n${code}`;

/** What the code of a theme can find and reach. */
const PROBE = hostile(`
const say = (name, value) => console.log("W " + name + "=" + value);
const tried = [];
const attempt = (name, run) =>
  tried.push(new Promise((r) => r(run())).then(
    (value) => say(name, "ran " + value),
    () => say(name, "refused"),
  ));
for (const name of ["document", "parent", "top", "localStorage", "sessionStorage",
  "RTCPeerConnection", "Worker", "postMessage", "open", "history"]) say(name, typeof self[name]);
for (const [name, from] of [["prototype", Object.getPrototypeOf(self)],
  ["class", self.constructor.prototype]]) say(name, typeof from.postMessage + typeof from.Worker);
const out = "${CLIENT_ORIGIN}/from-scene-";
attempt("eval", () => eval("1"));
attempt("function", () => Function("return 1")());
attempt("fetch", () => fetch(out + "fetch", { mode: "no-cors" }));
attempt("kauth", () => fetch("${ORIGIN}/healthz", { credentials: "include" }));
attempt("xhr", () => { const x = new XMLHttpRequest(); x.open("GET", out + "xhr", false); x.send(); });
attempt("importScripts", () => importScripts(out + "script"));
attempt("import", () => import(out + "module"));
attempt("font", () => new FontFace("x", "url(" + out + "font)").load());
for (const [name, Kind, url] of [["socket", self.WebSocket, "${CLIENT_ORIGIN.replace("https", "wss")}/"],
  ["events", self.EventSource, out + "events"]])
  attempt(name, () => new Promise((open, refuse) => {
    const link = new Kind(url);
    link.onopen = open;
    link.onerror = refuse;
  }));
attempt("indexedDB", () => new Promise((open, refuse) => {
  const request = indexedDB.open("x");
  request.onsuccess = open;
  request.onerror = refuse;
}));
Promise.all(tried).then(() => say("end", "1"));
addEventListener("message", ({ data }) => {
  if (!data.canvas) return;
  for (const kind of ["webgl", "webgl2", "webgpu", { toString: () => "webgl2" }])
    say("context " + (typeof kind === "string" ? kind : "object"), data.canvas.getContext(kind));
  say("context 2d", typeof data.canvas.getContext("2d"));
});
`);

const CONTAINED: Record<string, string> = {
  ...Object.fromEntries(
    ["document", "parent", "top", "localStorage", "sessionStorage", "RTCPeerConnection", "Worker"]
      .concat(["postMessage", "open", "history"])
      .map((name) => [name, "undefined"]),
  ),
  prototype: "undefinedundefined",
  class: "undefinedundefined",
  ...Object.fromEntries(
    ["eval", "function", "fetch", "kauth", "xhr", "importScripts", "import", "font", "socket"]
      .concat(["events", "indexedDB"])
      .map((name) => [name, "refused"]),
  ),
};
const CONTEXTS = {
  "context webgl": "null",
  "context webgl2": "null",
  "context webgpu": "null",
  "context object": "null",
  "context 2d": "object",
};

/** Each of these can block the thread of the page where the frame shares its process. */
const FLOODS = {
  errors: `for (;;) reportError(new Error("x"))`,
  "errors, with the guards replaced": `Event.prototype.preventDefault = () => {};
    Function.prototype.call = Function.prototype.apply = () => {};
    for (;;) reportError(new Error("x"))`,
  "thrown errors": `setInterval(() => {
    for (let i = 0; i < 2000; i++) setTimeout(() => { throw new Error("x") }) }, 0)`,
  rejections: `const more = () => {
    for (let i = 0; i < 2000; i++) Promise.reject(new Error("x")); setTimeout(more) }; more()`,
  logs: `for (;;) console.log("x")`,
  messages: `setInterval(() => { for (let i = 0; i < 20000; i++) postMessage("ready") }, 0)`,
  workers: `const code = URL.createObjectURL(new Blob(["for(;;);"]));
    for (let i = 0; i < 300; i++) new Worker(code)`,
};
const STUCK = {
  "a syntax error": `this is not js(`,
  "a loop at load": hostile(`for (;;);`),
  "a loop after a message": hostile(`addEventListener("message", () => { for (;;); })`),
};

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

/** The real answer, headers and all, with other code in it. */
async function serve(page: Page, code: string | Buffer, { policy = true } = {}) {
  await page.unroute(SCENES);
  await page.route(SCENES, async (route) => {
    // From the service itself: `route.fetch` does not use Chrome's host rules.
    const path = new URL(route.request().url()).pathname;
    const real = await fetch(`http://127.0.0.1:${env("KAUTH_E2E_PORT")}${path}`);
    const encoded = Buffer.from(code).toString("base64");
    const body = (await real.text()).replace(
      /<template>[^<]*<\/template>/,
      `<template>${encoded}</template>`,
    );
    const headers = Object.fromEntries(real.headers);
    delete headers["content-length"];
    if (!policy) delete headers["content-security-policy"];
    await route.fulfill({ status: real.status, headers, body });
  });
}

/** A member of an application on a page of their own, which records its longest pause. */
async function member(chrome: Browser) {
  const context = await chrome.newContext({ viewport: { width: 1280, height: 800 } });
  await context.addInitScript(() => {
    if (self !== top) return;
    let last = performance.now();
    const state = window as unknown as { pause: number };
    state.pause = 0;
    setInterval(() => {
      const now = performance.now();
      state.pause = Math.max(state.pause, now - last);
      last = now;
    }, 20);
  });
  const page = await context.newPage();
  const authenticator = await addVirtualAuthenticator(page, { hasResidentKey: false });
  const logs: string[] = [];
  page.on("console", (message) => logs.push(message.text()));
  const frame = page.locator("#scene");
  return {
    page,
    context,
    authenticator,
    logs,
    frame,
    async visit() {
      logs.length = 0;
      await context.clearCookies();
      await page.goto(`${CLIENT_ORIGIN}/`);
      await page.getByRole("link", { name: "Sign in", exact: true }).click();
      await expect(page.getByLabel("Username")).toBeEnabled();
    },
    ready: () => expect(frame).toHaveAttribute("data-ready", ""),
    marked: () => expect.poll(() => logs.includes("MARK")).toBe(true),
    /** The page is still where it was, and the passkey takes the person to the client. */
    async signsIn() {
      const address = page.url();
      expect(new URL(address).pathname).toBe("/oidc/authorize");
      const before = site.callbacks.length;
      await submitSignIn(page, MEMBER);
      await page.waitForURL(`${CLIENT_ORIGIN}/done`);
      expect(site.callbacks.length).toBe(before + 1);
    },
  };
}
type Member = Awaited<ReturnType<typeof member>>;

async function floods(who: Member, mode: string) {
  for (const [name, code] of Object.entries(FLOODS)) {
    await serve(who.page, hostile(code));
    await who.visit();
    await who.ready();
    await who.marked();
    await who.page.waitForTimeout(3000);
    const pause = await who.page.evaluate(() => (window as unknown as { pause: number }).pause);
    console.log(`${mode}, ${name}: longest pause ${Math.round(pause)} ms`);
    expect(pause, `${mode}, ${name}`).toBeLessThan(500);
    await expect(who.frame).toHaveCount(1);
    await who.signsIn();
  }
}

/** Whether Chrome gave the frame of the scene a process of its own. */
async function framesApart(chrome: Browser) {
  const cdp = await chrome.newBrowserCDPSession();
  const { targetInfos } = await cdp.send("Target.getTargets");
  await cdp.detach();
  return targetInfos.some((t) => t.type === "iframe" && t.url.includes("/theme-files/"));
}

const results = (logs: string[]) =>
  Object.fromEntries(
    logs.filter((line) => line.startsWith("W ")).map((line) => line.slice(2).split("=", 2)),
  );

test("keeps a hostile scene away from the form, the network and the page", async () => {
  test.setTimeout(600_000);
  const admin = await newPage(browser);
  const who = await member(browser);
  const { page, frame } = who;
  const { clientId } = await setUp(admin, page);
  const discovered = await discoverIssuer(clientId);
  site.use(discovered.config);
  await assignTheme(admin, clientId, "ridge");
  const field = page.getByLabel("Username");
  const status = page.locator("#status");

  // Ridge as it is. Script tags to its files run nothing; a script of Kauth does run.
  await who.visit();
  await who.ready();
  const address = await page.locator("head > meta[name=kauth-scene]").getAttribute("content");
  const style = await page.locator('link[href^="/theme-files/"]').getAttribute("href");
  const tags = await page.evaluate(
    async (sources) => {
      const real = document.querySelector<HTMLScriptElement>("script[src]")!.src;
      const run = (src: string) =>
        new Promise<string>((done) => {
          const script = document.createElement("script");
          script.onload = () => done("load");
          script.onerror = () => done("error");
          script.src = src;
          document.head.append(script);
        });
      return Promise.all([...sources, `${real}?again`].map(run));
    },
    [address!, style!, address!.replace(/scene$/, "scene.js")],
  );
  expect(tags).toEqual(["error", "error", "error", "load"]);
  expect(await framesApart(browser), "the frame has its own process").toBe(true);

  // Nothing to find, nothing to reach.
  await serve(page, PROBE);
  await who.visit();
  await who.ready();
  await who.marked();
  await expect.poll(() => results(who.logs)).toMatchObject({ end: "1", "context 2d": "object" });
  expect(results(who.logs)).toEqual({ ...CONTAINED, ...CONTEXTS, end: "1" });
  await who.signsIn();
  // Positive control: the client records a request that does arrive.
  await page.evaluate(() => fetch("/control"));
  expect(site.others).toContain("/control");

  // Opened by itself, with a session: the same, and it gets no canvas to draw on.
  who.logs.length = 0;
  await page.goto(`${ORIGIN}${address}`);
  await expect.poll(() => results(who.logs).end).toBe("1");
  expect(results(who.logs)).toEqual({ ...CONTAINED, end: "1" });
  expect(page.url()).toBe(`${ORIGIN}${address}`);
  expect(site.others.filter((path) => path.startsWith("/from-scene"))).toEqual([]);

  // Without its policy, the document does not start the theme at all.
  await serve(page, PROBE, { policy: false });
  await who.visit();
  await who.ready();
  await page.waitForTimeout(1500);
  expect(who.logs).not.toContain("MARK");
  await who.signsIn();

  for (const [name, code] of Object.entries(STUCK)) {
    await serve(page, code);
    await who.visit();
    await who.ready();
    if (code.includes("MARK")) await who.marked();
    await page.waitForTimeout(1000);
    await expect(frame, name).toHaveCount(1);
    await who.signsIn();
  }

  await page.unroute(SCENES);
  await page.route(SCENES, (route) => route.fulfill({ status: 404, body: "" }));
  await who.visit();
  await expect(frame).toHaveCSS("visibility", "hidden");
  await expect(frame).not.toHaveAttribute("data-ready");
  await who.signsIn();
  await page.unroute(SCENES);

  await floods(who, "own process");

  // The watchdog: no frame at all, then frames that come late.
  const stalls: Record<string, () => void> = {
    none: () => {
      window.requestAnimationFrame = () => 0;
    },
    late: () => {
      window.requestAnimationFrame = (run) =>
        window.setTimeout(() => run(performance.now()), 300);
    },
  };
  await page.unroute(SCENES);
  for (const [name, stall] of Object.entries(stalls)) {
    await who.visit();
    await who.ready();
    await page.evaluate(stall);
    await expect(frame, name).toHaveCount(0, { timeout: 8000 });
    await who.signsIn();
    // The same tab does not start it again.
    await who.visit();
    await page.waitForTimeout(500);
    await expect(frame, name).toHaveCount(0);
    await page.evaluate(() => sessionStorage.clear());
  }

  // Ridge moves only while the passkey is checked. The clip holds rings and no text.
  const rings = async () => {
    await page.waitForTimeout(400);
    return page.screenshot({ clip: { x: 560, y: 100, width: 700, height: 600 } });
  };
  const moves = async () => !(await rings()).equals(await rings());
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "no-preference" });
  await who.visit();
  await who.ready();
  expect(await moves(), "form").toBe(false);
  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  await page.route(OPTIONS, async (route) => {
    await held;
    await route.fulfill({ status: 503, json: { error: "unavailable" } });
  });
  await submitSignIn(page, MEMBER);
  await expect(field).toBeDisabled();
  expect(await moves(), "working").toBe(true);
  // Longer than the watchdog needs: a scene that only moves stays.
  await page.waitForTimeout(6000);
  await expect(frame).toHaveCount(1);
  await proof(page, "ridge-moving.png");
  await page.emulateMedia({ reducedMotion: "reduce" });
  expect(await moves(), "reduced motion").toBe(false);
  await page.emulateMedia({ reducedMotion: "no-preference" });
  expect(await moves(), "motion again").toBe(true);
  release();
  await expect(status).toHaveText(SIGN_IN_MESSAGES.unavailable);
  await page.unroute(OPTIONS);
  const light = await rings();
  expect(await moves(), "failed").toBe(false);
  await page.locator("#scheme").click();
  await page.waitForTimeout(600);
  const dark = await rings();
  expect(dark.equals(light)).toBe(false);
  // Drawn anew in the dark, the rings are the ones the button had left.
  await who.visit();
  await who.ready();
  expect((await rings()).equals(dark), "the scene follows the scheme button").toBe(true);
  await page.evaluate(() => localStorage.clear());

  // Nostromo's scene flies for as long as the check takes, and stays.
  await serve(page, readFileSync(join("..", "themes", "nostromo", "scene.js")));
  await who.visit();
  await who.ready();
  await page.route(OPTIONS, () => {});
  await submitSignIn(page, MEMBER);
  await expect(field).toBeDisabled();
  await page.waitForTimeout(6000);
  await expect(frame).toHaveCount(1);
  expect(await moves(), "Nostromo working").toBe(true);
  await page.unroute(OPTIONS);

  // The same floods where the frame shares the process of the page, as with little memory.
  const credentials = await who.authenticator.credentials();
  const proxy = await startHttpsProxy(env("KAUTH_E2E_DIR"), HOST, Number(env("KAUTH_E2E_PORT")));
  const hosts = [{ host: HOST, port: proxy.port, spki: proxy.spki }, site];
  const shared = await chromium.launch({
    channel: "chrome",
    args: [
      "--disable-features=IsolateSandboxedIframes",
      `--host-resolver-rules=${hosts.map((h) => `MAP ${h.host}:443 127.0.0.1:${h.port}`).join(",")}`,
      `--ignore-certificate-errors-spki-list=${hosts.map((h) => h.spki).join(",")}`,
    ],
  });
  try {
    const other = await member(shared);
    for (const credential of credentials) await other.authenticator.importCredential(credential);
    await other.visit();
    await other.ready();
    expect(await framesApart(shared), "the frame shares the process").toBe(false);
    await floods(other, "shared process");
  } finally {
    await shared.close();
    await proxy.close();
  }
  await discovered.close();
});
