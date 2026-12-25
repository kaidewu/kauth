import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../index.html");
const sources = [
  "../src/sign-in.ts",
  "../src/sign-in-flow.ts",
  "../src/api/session.ts",
  "../src/api/http.ts",
  "../src/views/sign-in.ts",
  "../src/webauthn.ts",
].map(read);

describe("sign-in page", () => {
  it("has the language, landmark, heading and live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Sign in<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
  });

  it("asks only for a username", () => {
    expect(html.match(/<input/g)).toHaveLength(1);
    expect(html).toContain('<label for="username">');
    const input = html.match(/<input\s[^>]*>/)?.[0];
    expect(input).toContain('autocomplete="username"');
    expect(input).toContain('autocapitalize="none"');
    expect(input).toContain('spellcheck="false"');
    expect(html).not.toMatch(/password|one-time-code|totp/i);
  });

  it("cannot submit natively before the script enables it", () => {
    expect(html).toContain('<fieldset id="fields" disabled>');
    expect(html).toContain('method="post"');
  });

  it("links to the console and to passkey management", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual(['<a href="/console">', '<a href="/passkeys">']);
  });

  it("has no inline script or style and no absolute URL", () => {
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });

  it.each([/localStorage/, /sessionStorage/, /document\.title/, /\bconsole\.(log|error|warn|info|debug)/])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toMatch(needle);
    },
  );
});
