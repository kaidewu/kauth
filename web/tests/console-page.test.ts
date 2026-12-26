import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../console.html");
const sources = [
  "../src/console.ts",
  "../src/console-flow.ts",
  "../src/views/console.ts",
  "../src/views/sessions.ts",
  "../src/views/time.ts",
  "../src/api/accounts.ts",
  "../src/access.ts",
  "../src/views/orbit.ts",
].map(read);

describe("console page", () => {
  it("has the language, landmark, heading and live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Accounts<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
  });

  it("has sign-out and a create form that only scripting can enable", () => {
    expect(html).toContain('<button id="sign-out" class="link" type="button" disabled>');
    expect(html.match(/<form/g)).toHaveLength(7);
    expect(html).toContain('<fieldset id="actions" disabled>');
    expect(html.match(/<input/g)).toHaveLength(3);
    expect(html.match(/<input[^>]*autocomplete="off"/g)).toHaveLength(3);
    expect(html).toContain('<label for="new-username">');
    expect(html.match(/<a [^>]*>/g)).toEqual([
      '<a href="/console" aria-current="page">',
      '<a href="/applications">',
      '<a href="/groups">',
      '<a href="/audit">',
      '<a class="link" href="/passkeys">',
    ]);
  });

  it("has seven named dialogs, the destructive ones with safe initial focus", () => {
    expect(html.match(/<dialog[^>]*aria-labelledby=/g)).toHaveLength(7);
    expect(html).toContain('<button id="grant-cancel" type="button" autofocus>Cancel</button>');
    expect(html).toContain('<button id="revoke-cancel" type="button" autofocus>Cancel</button>');
    expect(html).toContain('<button id="recover-cancel" type="button" autofocus>');
    expect(html).toContain('<label for="new-name">New name</label>');
    expect(html).toContain('<button id="disable-cancel" type="button" autofocus>');
    expect(html).not.toContain('method="dialog"');
    const [create, ...others] = html.match(/<dialog[\s\S]*?<\/dialog>/g) ?? [];
    expect(create).toContain('<label for="new-username">Username</label>');
    for (const dialog of others) expect(dialog).not.toMatch(/username/i);
  });

  it("shows the email errors next to the field, which the server alone checks", () => {
    expect(html).toContain('<form id="set-email" method="post" novalidate>');
    expect(html).toContain('<p id="email-message" aria-live="polite"></p>');
    expect(html).toMatch(/type="text"\s+inputmode="email"\s+aria-describedby="email-rules email-message"/);
    expect(html).toContain('<button id="email-remove" type="button">');
    expect(html).not.toContain("maxlength");
  });

  it("keeps one status and hides the code and accounts at first", () => {
    expect(html.match(/role="status"/g)).toHaveLength(1);
    expect(html).not.toContain("<output");
    expect(html).toMatch(/<section id="activation"[^>]* hidden>/);
    expect(html).toContain('<div id="management" hidden>');
    expect(html.indexOf('id="status"')).toBeLessThan(html.indexOf('id="activation"'));
  });

  it("keeps the code outside the record, which is drawn again after every action", () => {
    expect(html.indexOf('id="activation"')).toBeLessThan(html.indexOf('id="record"'));
    expect(html.slice(html.indexOf('id="activation"'), html.indexOf('id="record"'))).toContain(
      "</section>",
    );
  });

  it("keeps the record and its sessions hidden, inside the fieldset, with a focusable name", () => {
    expect(html).toMatch(/<section id="record"[^>]* hidden>/);
    expect(html).toMatch(/<section id="session-panel"[^>]* hidden>/);
    expect(html).toContain('<h2 id="record-name" class="big" tabindex="-1">');
    expect(html.indexOf('id="session-panel"')).toBeLessThan(html.indexOf("</fieldset>"));
  });

  it("clears the code on pagehide", () => {
    expect(sources[0]).toMatch(/addEventListener\("pagehide", \(\) => \{[^}]*flow\.hidden\(\);/);
  });

  it("has no inline script or style and no absolute URL", () => {
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });

  it.each([/localStorage/, /sessionStorage/, /document\.title/, /innerHTML/, /history\./, /\bconsole\.(log|error|warn|info|debug)/])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toMatch(needle);
    },
  );
});
