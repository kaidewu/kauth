import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import type { SignOutState } from "../src/sign-out-flow";
import { createSignOutView } from "../src/views/sign-out";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../sign-out.html");
const flat = html.replace(/\s+/g, " ");
const sources = [
  "../src/sign-out.ts",
  "../src/sign-out-flow.ts",
  "../src/api/sign-out.ts",
  "../src/api/http.ts",
  "../src/views/sign-out.ts",
].map(read);

describe("sign-out page", () => {
  it("has the language, landmark, heading and one live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toContain('<h1 id="title" tabindex="-1">Sign out</h1>');
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
    expect(html.match(/role="status"/g)).toHaveLength(1);
    expect(flat).toContain("<noscript><p>This page needs JavaScript. Your session is still open.");
  });

  it("has the placeholder the server replaces exactly once", () => {
    expect(html.split("end-session-request")).toHaveLength(2);
    expect(html).toContain('<meta name="sign-out-request" content="end-session-request" />');
  });

  it("starts with every state hidden and no danger button", () => {
    for (const id of ["ask", "ended", "unchanged", "confirm", "stay", "retry", "sign-in", "open"]) {
      expect(html).toMatch(new RegExp(`id="${id}"[^>]* hidden>`));
    }
    expect(html).not.toContain("danger");
    expect(html.indexOf('id="confirm"')).toBeLessThan(html.indexOf('id="stay"'));
    expect(html.match(/<a [^>]*>/g)).toEqual(['<a href="/">', '<a href="/">']);
  });

  it("has no inline script or style and no absolute URL", () => {
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });

  it.each([/localStorage/, /sessionStorage/, /document\.title/, /innerHTML/, /\bconsole\.(log|error|warn|info|debug)/])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toMatch(needle);
    },
  );

  it("listens for a restore from the back/forward cache", () => {
    expect(sources[0]).toContain('addEventListener("pageshow"');
  });
});

function view() {
  const elements = new Map<string, ReturnType<typeof element>>();
  function element() {
    return {
      hidden: true,
      textContent: "",
      dataset: {} as Record<string, string>,
      focus: vi.fn(),
      addEventListener: vi.fn(),
    };
  }
  const at = (id: string) => {
    const found = elements.get(id) ?? element();
    elements.set(id, found);
    return found;
  };
  const page = createSignOutView({ getElementById: at } as unknown as Document);
  const visible = () =>
    [...elements].filter(([id, found]) => !found.hidden && !["title", "status", "signed-in-user"].includes(id))
      .map(([id]) => id);
  return { page, at, visible };
}

const states: [SignOutState, string, string[], "title" | "status" | undefined][] = [
  [{ name: "working" }, "Sign out", [], undefined],
  [{ name: "confirm", username: "ada" }, "Sign out of Kauth?", ["ask", "confirm", "stay"], "title"],
  [{ name: "signed_out" }, "You are signed out", ["ended", "sign-in"], "title"],
  [{ name: "kept" }, "You are still signed in", ["unchanged", "open"], "title"],
  [{ name: "sign_out_unconfirmed" }, "Sign out", ["retry"], "status"],
];

describe("sign-out view", () => {
  it.each(states)("draws %o", (state, heading, parts, focused) => {
    const { page, at, visible } = view();
    page.show(state);
    expect(at("title").textContent).toBe(heading);
    expect(visible()).toEqual(parts);
    expect(at("title").focus).toHaveBeenCalledTimes(focused === "title" ? 1 : 0);
    expect(at("status").focus).toHaveBeenCalledTimes(focused === "status" ? 1 : 0);
    expect(at("signed-in-user").textContent).toBe(state.name === "confirm" ? "ada" : "");
    expect(at("status").dataset.state).toBe(state.name);
  });

  it("says what is happening, and that a failure left it unconfirmed", () => {
    const { page, at } = view();
    page.show({ name: "working" });
    expect(at("status").textContent).toBe("Signing out.");
    page.show({ name: "sign_out_unconfirmed" });
    expect(at("status").textContent).toBe(
      "Sign-out is not confirmed. Your session may still be active. Try again.",
    );
  });
});
