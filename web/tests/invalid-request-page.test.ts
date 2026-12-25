import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const html = readFileSync(
  fileURLToPath(new URL("../invalid-request.html", import.meta.url)),
  "utf8",
);

describe("invalid request page", () => {
  it("has the language, landmark, heading and text", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Invalid <span class="whole">sign-in<\/span> request<\/h1>[\s\S]*<\/main>/);
    const text = html.replace(/\s+/g, " ");
    expect(text).toContain("This sign-in request is not valid.");
    expect(text).toContain(
      "Go back to the application and start again. If this keeps happening, tell its administrator.",
    );
  });

  it("has no link, script, inline style or absolute URL", () => {
    expect(html).not.toMatch(/<a[\s>]/);
    expect(html).not.toContain("<script");
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });
});
