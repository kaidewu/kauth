import { readFileSync } from "node:fs";
import { join } from "node:path";
import { chromium, expect, type Browser, type Page } from "@playwright/test";
import { type HttpsProxy, spkiHash, startHttpsProxy } from "./https-proxy";

export const HOST = "auth.kauth.test";
export const ORIGIN = `https://${HOST}`;

export function env(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error("run through the Rust browser tests in tests/");
  return value;
}

/** A file in the per-run scratch directory, which the Rust harness deletes. */
export const scratch = (name: string) => join(env("KAUTH_E2E_DIR"), name);

/** A cluster ingress terminates TLS itself, with a certificate already in the scratch directory. */
function ingressProxy(port: number): HttpsProxy {
  const cert = readFileSync(scratch(`${HOST}.crt`));
  return { port, cert, spki: spkiHash(cert), close: () => Promise.resolve() };
}

/** `others` are further HTTPS servers on this machine that Chrome reaches by name. */
export async function launchChrome(
  others: { host: string; port: number; spki: string }[] = [],
): Promise<{ browser: Browser; proxy: HttpsProxy; close(): Promise<void> }> {
  const ingress = process.env.KAUTH_E2E_INGRESS_PORT;
  const proxy = ingress
    ? ingressProxy(Number(ingress))
    : await startHttpsProxy(env("KAUTH_E2E_DIR"), HOST, Number(env("KAUTH_E2E_PORT")));
  const hosts = [{ host: HOST, port: proxy.port, spki: proxy.spki }, ...others];
  const browser = await chromium.launch({
    channel: "chrome",
    args: [
      `--host-resolver-rules=${hosts.map(({ host, port }) => `MAP ${host}:443 127.0.0.1:${port}`).join(",")}`,
      `--ignore-certificate-errors-spki-list=${hosts.map(({ spki }) => spki).join(",")}`,
    ],
  });
  return {
    browser,
    proxy,
    async close() {
      await browser.close();
      await proxy.close();
    },
  };
}

const SIGN_IN_OPTIONS = "/api/v1/sign-in/options";
export const SIGN_IN_CREDENTIAL = "/api/v1/sign-in/credential";

/**
 * A sign-in that offers one chosen credential, which the page itself would not do for a
 * credential the server no longer lists.
 */
export const forcedSignIn = (page: Page, username: string, id: string) =>
  page.evaluate(
    async ({ username, id, optionsPath, credentialPath }) => {
      const post = (path: string, body: unknown) =>
        fetch(path, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        });
      const begun = await (await post(optionsPath, { username })).json();
      const publicKey = PublicKeyCredential.parseRequestOptionsFromJSON({
        ...begun.options.publicKey,
        allowCredentials: [{ type: "public-key", id }],
      });
      const credential = (await navigator.credentials.get({ publicKey })) as PublicKeyCredential;
      return (await post(credentialPath, { credential: credential.toJSON() })).status;
    },
    { username, id, optionsPath: SIGN_IN_OPTIONS, credentialPath: SIGN_IN_CREDENTIAL },
  );

export async function expectStatus(page: Page, message: string) {
  const status = page.getByRole("status");
  await expect(status).toHaveText(message);
  await expect(status).toBeFocused();
}

const readLog = () => readFileSync(env("KAUTH_E2E_LOG_FILE"), "utf8");

export function logEvents() {
  return readLog()
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line).fields);
}

/** Indexes only: a failure must not print the value. */
export function expectAbsentFromLog(secrets: string[]) {
  const log = readLog();
  const leaked = secrets.flatMap((secret, index) => (log.includes(secret) ? [index] : []));
  expect(leaked, "indexes of secrets found in the service log").toEqual([]);
}
