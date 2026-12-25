import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { APPLICATION_MESSAGES, statusText } from "../src/views/applications";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../applications.html");
const sources = [
  "../src/applications.ts",
  "../src/applications-flow.ts",
  "../src/views/applications.ts",
  "../src/api/applications.ts",
].map(read);

describe("applications page", () => {
  it("has the language, landmark, heading and one live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Applications<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
    expect(html.match(/role="status"/g)).toHaveLength(1);
  });

  it("starts with the result and the management hidden and the form disabled", () => {
    expect(html).toMatch(/<section id="registration"[^>]* hidden>/);
    expect(html).toContain('<div id="management" hidden>');
    expect(html).toContain('<fieldset id="actions" disabled>');
    // The panel is drawn again after every change; the secret must not be inside it.
    const [secret, panel] = [html.indexOf('id="registration"'), html.indexOf('id="group-panel"')];
    expect(secret).toBeLessThan(panel);
    expect(html.slice(secret, panel)).toContain("</section>");
  });

  it("labels its controls and warns about the secret", () => {
    expect(html).toContain('<label for="new-application">');
    expect(html).toContain('<label for="new-callbacks">');
    expect(html).toContain("Shown once.");
    expect(html).toContain("Registration alone gives nobody access.");
  });

  it("has a hidden group panel inside the fieldset, after the list", () => {
    expect(html).toMatch(/<section id="group-panel"[^>]* aria-labelledby="allowed-title" hidden>/);
    expect(html).toContain('<h2 id="allowed-title" class="big" tabindex="-1">');
    expect(html).toContain('<label for="new-allowed">Group</label>');
    expect(html.indexOf('<ul id="applications" class="list">')).toBeLessThan(html.indexOf('id="group-panel"'));
    expect(html.indexOf('id="group-panel"')).toBeLessThan(html.indexOf("</fieldset>"));
    const flat = html.replace(/\s+/g, " ");
    expect(flat).toContain("Allowed groups of");
    expect(flat).toContain("No allowed groups. Nobody can enter this application.");
    expect(flat).toContain(
      "Only active members of an allowed group can enter. Kauth administrators get no exception.",
    );
    expect(flat).toContain("No other group to allow. Create groups on the groups page.");
  });

  it("shows the panel messages", () => {
    expect(APPLICATION_MESSAGES).toMatchObject({
      groups_failed: "The allowed groups could not be read. Try again.",
      group_allowed: "Group allowed.",
      group_removed: "Group removed.",
      not_found: "That application or group was not found.",
      signed_out:
        "You are no longer signed in as an administrator. Store the client secret, then reload the page.",
    });
  });

  it("links to the console's pages and has nothing inline or absolute", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual([
      '<a href="/console">',
      '<a href="/applications" aria-current="page">',
      '<a href="/groups">',
      '<a href="/audit">',
      '<a class="link" href="/passkeys">',
    ]);
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });

  it("clears the secret on pagehide", () => {
    expect(sources[0]).toContain('addEventListener("pagehide", () => flow.hidden())');
  });

  it.each([/localStorage/, /sessionStorage/, /document\.title/, /innerHTML/, /history\./, /\bconsole\.(log|error|warn|info|debug)/])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toMatch(needle);
    },
  );

  it("shows the arch messages and adds the stale note", () => {
    expect(APPLICATION_MESSAGES.registered).toBe(
      "Application registered. The client secret is below.",
    );
    expect(APPLICATION_MESSAGES.outcome_unknown).toBe(
      "The outcome is unknown. If the application is in the list, its secret is lost: register it again under another name.",
    );
    expect(statusText({ name: "registered" })).toBe(APPLICATION_MESSAGES.registered);
    expect(statusText({ name: "registered", stale: true })).toContain("may be out of date");
  });
});
