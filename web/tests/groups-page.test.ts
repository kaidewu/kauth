import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { deleteNote, GROUP_MESSAGES, inUseText, statusText } from "../src/views/groups";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../groups.html");
const sources = [
  "../src/groups.ts",
  "../src/groups-flow.ts",
  "../src/views/groups.ts",
  "../src/api/groups.ts",
  "../src/views/delete-dialog.ts",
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

  it("names the record's buttons with the group and marks Delete as dangerous", () => {
    expect(html).toMatch(/<button id="rename-open"[^>]*aria-labelledby="rename-open members-group"/);
    expect(html).toMatch(
      /id="delete-open"\s+class="danger"\s+type="button"\s+aria-labelledby="delete-open members-group"/,
    );
  });

  it("keeps the rename and delete dialogs static and outside the fieldset", () => {
    for (const id of ["rename-dialog", "delete-dialog"]) {
      expect(html.indexOf(`id="${id}"`)).toBeGreaterThan(html.indexOf("</fieldset>"));
    }
    expect(html).toContain('<label for="new-name">');
    expect(html).toContain('aria-describedby="name-rules rename-note"');
    expect(html).toContain('<label for="delete-typed">Type <strong id="delete-expected">');
    expect(html).toContain('aria-labelledby="delete-title" aria-describedby="delete-note"');
    expect(html).toContain('<button id="delete-cancel" type="button">');
    expect(html).toContain(
      '<button id="delete-submit" class="danger" type="submit" disabled>Delete group</button>',
    );
    expect(html).not.toMatch(/id="delete-typed"[^>]*placeholder/);
  });

  it("says how many members a delete affects", () => {
    expect(deleteNote(0)).toBe("It has no members. This cannot be undone.");
    expect(deleteNote(1)).toBe("It has 1 member. Their account stays. This cannot be undone.");
    expect(deleteNote(3)).toBe("It has 3 members. Their accounts stay. This cannot be undone.");
  });

  it("says why a group cannot be deleted", () => {
    const named = (...names: string[]) =>
      names.map((name) => ({ client_id: name, name, callbacks: [], sign_out_addresses: [] }));
    expect(inUseText([])).toBe("");
    expect(inUseText(named("grafana"))).toBe(
      "Allowed by grafana. Remove the group from it to delete it.",
    );
    expect(inUseText(named("grafana", "wiki"))).toBe(
      "Allowed by grafana and wiki. Remove the group from them to delete it.",
    );
    expect(inUseText(named("grafana", "wiki", "docs"))).toContain("grafana, wiki, and docs");
    expect(inUseText(undefined)).toContain("could not be read");
  });

  it("links to the console's pages and has nothing inline or absolute", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual([
      '<a href="/console">',
      '<a href="/applications">',
      '<a href="/groups" aria-current="page">',
      '<a href="/audit">',
      '<a href="/themes">',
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
