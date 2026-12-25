import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../enroll.html");
const sources = [
  "../src/enroll.ts",
  "../src/enrollment-flow.ts",
  "../src/api/enrollment.ts",
  "../src/api/http.ts",
  "../src/views/enrollment.ts",
].map(read);

describe("enrollment page", () => {
  it("has the language, landmark, heading and live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Register a passkey<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
  });

  it.each([
    ["username", "username"],
    ["code", "one-time-code"],
  ])("labels the %s field and hints its content", (id, autocomplete) => {
    expect(html).toContain(`<label for="${id}">`);
    const input = html.match(new RegExp(`<input\\s+id="${id}"[^>]*>`))?.[0];
    expect(input).toContain(`autocomplete="${autocomplete}"`);
    expect(input).toContain('autocapitalize="none"');
    expect(input).toContain('spellcheck="false"');
  });

  it("cannot submit natively before the script enables it", () => {
    expect(html).toContain('<fieldset id="fields" disabled>');
    expect(html).toContain('method="post"');
  });

  it("links only to the sign-in page", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual(['<a href="/">']);
  });

  it.each(["http://", "https://", "<style", "onpaste"])("does not contain %s", (needle) => {
    expect(html).not.toContain(needle);
  });

  it("has no inline script or style", () => {
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toMatch(/\sstyle=/);
  });

  it.each(["localStorage", "sessionStorage", "console.", "location", "document.title"])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toContain(needle);
    },
  );
});
