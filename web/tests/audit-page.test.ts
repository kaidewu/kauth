import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { AUDIT_MESSAGES, outcomeText, partyLines, statusText } from "../src/views/audit";
import type { AuditEventResponse } from "../src/types/audit";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../audit.html");
const sources = [
  "../src/audit.ts",
  "../src/audit-flow.ts",
  "../src/views/audit.ts",
  "../src/api/audit.ts",
].map(read);

const event: AuditEventResponse = {
  id: 1,
  occurred_at: "2030-01-02T03:04:05.000000Z",
  operation: "sign_in",
  outcome: "success",
  reason: null,
  actor_kind: "account",
  actor_id: "a1",
  actor_username: "test-operator",
  target_account_id: null,
  target_username: null,
  group_id: null,
  group_name: null,
  application_id: null,
  application_name: null,
  passkey_id: null,
  session_id: null,
};

describe("audit page", () => {
  it("has the language, landmark, heading, one live region and a labelled filter", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Security events<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
    expect(html.match(/role="status"/g)).toHaveLength(1);
    expect(html).toContain('<label for="operation">Operation</label>');
    expect(html).toContain('<select id="operation" autocomplete="off" disabled>');
    expect(html).toContain('<option value="">All events</option>');
    expect(html).toContain('<ol id="events" class="trail"></ol>');
    expect(html).toContain('<button id="older" type="button" hidden>');
  });

  it("links to the console's pages and has nothing inline or absolute", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual([
      '<a href="/console">',
      '<a href="/applications">',
      '<a href="/groups">',
      '<a href="/audit" aria-current="page">',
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

  it("counts the added events", () => {
    expect(statusText({ name: "older_added", added: 1 })).toBe("1 older event added.");
    expect(statusText({ name: "older_added", added: 2 })).toBe("2 older events added.");
    expect(statusText({ name: "empty" })).toBe(AUDIT_MESSAGES.empty);
  });

  it("says the outcome in words, with the stored reason", () => {
    expect(outcomeText(event)).toBe("Success");
    expect(outcomeText({ ...event, outcome: "denied", reason: "expired" })).toBe(
      "Denied (expired)",
    );
  });

  it("names who acted and each present target, falling back to ids", () => {
    expect(partyLines(event)).toEqual(["By: test-operator"]);
    expect(partyLines({ ...event, actor_kind: "operator" })).toEqual(["By: Operator"]);
    expect(partyLines({ ...event, actor_kind: "unauthenticated" })).toEqual([
      "By: Not signed in",
    ]);
    expect(
      partyLines({
        ...event,
        actor_username: null,
        target_account_id: "a2",
        target_username: "test-member",
        group_id: "g1",
        application_id: "c1",
        application_name: "test-wiki",
        passkey_id: "p1",
        session_id: "s1",
      }),
    ).toEqual([
      "By: a1",
      "User: test-member",
      "Group: g1",
      "Application: test-wiki",
      "Passkey: p1",
      "Session: s1",
    ]);
  });
});
