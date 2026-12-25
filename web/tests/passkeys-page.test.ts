import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { canRemove, PASSKEY_MESSAGES, statusText } from "../src/views/passkeys";
import { localTime } from "../src/views/time";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../passkeys.html");
const sources = [
  "../src/passkeys.ts",
  "../src/passkeys-flow.ts",
  "../src/webauthn.ts",
  "../src/views/passkeys.ts",
  "../src/views/time.ts",
  "../src/api/passkeys.ts",
].map(read);

describe("passkeys page", () => {
  it("has the language, landmark, heading and one live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Passkeys<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
    expect(html.match(/role="status"/g)).toHaveLength(1);
  });

  it("starts with the list and the panel hidden and nothing enabled", () => {
    expect(html).toContain('<div id="management" hidden>');
    expect(html).toContain('<fieldset id="actions" class="stack" disabled>');
    expect(html).toContain('<div id="create-panel" class="reading" hidden>');
    expect(html).toContain('<button id="sign-out" type="button" disabled>');
    expect(html).toContain('<p id="only-passkey" class="muted" hidden>');
  });

  it("has a named removal dialog outside the fieldset, focused on Cancel", () => {
    expect(html).toContain('aria-labelledby="remove-title" aria-describedby="remove-note"');
    expect(html.indexOf("<dialog")).toBeGreaterThan(html.indexOf("</fieldset>"));
    expect(html).toContain('<button id="remove-cancel" type="button" autofocus>');
    expect(html).not.toContain('method="dialog"');
  });

  it("links only to the sign-in page and has nothing inline or absolute", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual(['<a href="/">']);
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });

  it("drops ceremony state on pagehide", () => {
    expect(sources[0]).toContain('addEventListener("pagehide", () => flow.hidden())');
  });

  it.each([/localStorage/, /sessionStorage/, /document\.title/, /innerHTML/, /history\./, /\bconsole\.(log|error|warn|info|debug)/])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toMatch(needle);
    },
  );
});

describe("passkeys view rules", () => {
  it("offers removal only when another passkey remains", () => {
    const passkey = { id: "test-id", created_at: "2030-01-02T03:04:05.000000Z", last_used_at: null };
    expect(canRemove([passkey])).toBe(false);
    expect(canRemove([passkey, passkey])).toBe(true);
  });

  it("shows seconds and a valid datetime for a microsecond timestamp", () => {
    const { machine, text } = localTime("2030-01-02T03:04:05.123456Z");
    expect(machine).toBe("2030-01-02T03:04:05.123Z");
    expect(text).toMatch(/:04:05/);
  });

  it("adds the stale note to the outcome", () => {
    expect(statusText({ name: "added" })).toBe(PASSKEY_MESSAGES.added);
    expect(statusText({ name: "added", stale: true })).toContain("may be out of date");
  });
});
