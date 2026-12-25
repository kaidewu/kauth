import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../denied.html");

async function returnLink(search: string) {
  const link = { href: "" };
  const line = { hidden: true };
  vi.stubGlobal("location", { search });
  vi.stubGlobal("document", {
    getElementById: (id: string) => (id === "return" ? link : line),
  });
  vi.resetModules();
  await import("../src/denied");
  expect(line.hidden).toBe(false);
  return new URL(link.href, "https://kauth.test");
}

afterEach(() => vi.unstubAllGlobals());

describe("denied page", () => {
  it("has the language, landmark, heading and text", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Access denied<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain("<p>You do not have access to this application.</p>");
    expect(html).toContain("<p>Ask your administrator if you need it.</p>");
  });

  it("offers two links, the return one hidden until the script builds it", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual(['<a id="return">', '<a href="/">']);
    expect(html).toContain('<p id="return-line" hidden><a id="return">Return to the application</a></p>');
    expect(html).toContain('<a href="/">Use another account</a>');
  });

  it("has no inline script or style and no absolute URL", () => {
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });
});

describe("return link", () => {
  const state = `a&b=c+d%e "f" 'g'`;
  const redirect = "https://app.test/callback?tenant=one";

  it.each(["", "&prompt=none", "&prompt=login&prompt=none"])(
    "sets prompt=none once and keeps the request (%s)",
    async (prompt) => {
      const request = new URLSearchParams({ state, redirect_uri: redirect });
      const url = await returnLink(`?${request}${prompt}`);
      expect(url.pathname).toBe("/oidc/authorize");
      expect(url.searchParams.getAll("prompt")).toEqual(["none"]);
      expect(url.searchParams.get("state")).toBe(state);
      expect(url.searchParams.get("redirect_uri")).toBe(redirect);
    },
  );
});
