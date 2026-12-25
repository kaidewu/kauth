import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { GROUP_MESSAGES, statusText } from "../src/views/groups";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../groups.html");
const sources = [
  "../src/groups.ts",
  "../src/groups-flow.ts",
  "../src/views/groups.ts",
  "../src/api/groups.ts",
  "../src/session-menu.ts",
].map(read);

describe("groups page", () => {
  it("has the language, landmark, heading and one live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Groups<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
    expect(html.match(/role="status"/g)).toHaveLength(1);
  });

  it("starts hidden and disabled, with a focusable panel heading", () => {
    expect(html).toContain('<div id="management" hidden>');
    expect(html).toContain('<fieldset id="actions" disabled>');
    expect(html).toMatch(/<section id="member-panel"[^>]* aria-labelledby="members-title" hidden>/);
    expect(html).toContain('<h2 id="members-title" class="big" tabindex="-1">');
    expect(html.indexOf('id="member-panel"')).toBeLessThan(html.indexOf("</fieldset>"));
  });

  it("labels its controls", () => {
    expect(html).toContain('<label for="new-member">');
    expect(html).toContain('<label for="new-group">');
  });

  it("links to the console's pages and has nothing inline or absolute", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual([
      '<a href="/console">',
      '<a href="/applications">',
      '<a href="/groups" aria-current="page">',
      '<a href="/audit">',
      '<a class="link" href="/passkeys">',
    ]);
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });

  it("drops late answers on pagehide", () => {
    expect(sources[0]).toContain('addEventListener("pagehide", () => flow.hidden())');
  });

  it.each([/localStorage/, /sessionStorage/, /document\.title/, /innerHTML/, /history\./, /\bconsole\.(log|error|warn|info|debug)/])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toMatch(needle);
    },
  );

  it("adds the stale note to the outcome", () => {
    expect(statusText({ name: "created" })).toBe(GROUP_MESSAGES.created);
    expect(statusText({ name: "created", stale: true })).toContain("may be out of date");
  });
});
