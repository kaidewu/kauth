import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { SCENE_TOKENS } from "../src/login-scene";
import { loginState } from "../src/login-state";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");

const MARKS = ["<!--kauth:style-->", "<!--kauth:layout-->", "<!--kauth:block-->", "<!--kauth:end-->"];

const between = (text: string, start: string, end: string) =>
  text.split(start)[1]?.split(end)[0];

describe.each([
  { shell: "../login-sign-in.html", today: "../index.html", page: "sign-in", state: "form" },
  { shell: "../login-denied.html", today: "../denied.html", page: "denied", state: "denied" },
])("$shell", ({ shell, today, page, state }) => {
  const html = read(shell);
  const original = read(today);

  it("carries the block of today's page byte for byte", () => {
    const block = between(html, "<!--kauth:block-->", "<!--kauth:end-->");
    expect(block).toBe(between(original, "<main>", "</main>"));
  });

  it("has each mark once, in order", () => {
    for (const mark of MARKS) expect(html.split(mark)).toHaveLength(2);
    const places = MARKS.map((mark) => html.indexOf(mark));
    expect(places).toEqual([...places].sort((a, b) => a - b));
  });

  it("names its page and keeps the title", () => {
    expect(html).toContain(`<div class="page" data-page="${page}" data-state="${state}">`);
    expect(html).toContain('<body class="root">');
    expect(between(html, "<title>", "</title>")).toBe(between(original, "<title>", "</title>"));
  });

  it("loads only the base style, and nothing inline or from elsewhere", () => {
    expect(html.match(/<link [^>]*>/g)).toEqual([
      '<link rel="stylesheet" href="/src/login-base.css" />',
    ]);
    expect(html).not.toMatch(/<iframe|<canvas|<style|\sstyle=|https?:\/\//);
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
  });

  it("loads the scene script, and leaves naming a scene to the server", () => {
    expect(html).toContain('<script type="module" src="/src/login-scene.ts"></script>');
    expect(html).not.toContain("kauth-scene");
  });
});

describe.each([
  { real: "../login-sign-in.html", preview: "../login-preview-sign-in.html", script: "sign-in" },
  { real: "../login-denied.html", preview: "../login-preview-denied.html", script: "denied" },
])("$preview", ({ real, preview, script }) => {
  it("is the real page but for its script", () => {
    const line = `src="/src/${script}.ts"`;
    expect(read(real)).toContain(line);
    expect(read(preview)).toBe(read(real).replace(line, 'src="/src/login-preview.ts"'));
  });
});

describe("login base", () => {
  it("keeps hidden parts hidden from any theme", () => {
    const css = read("../src/login-base.css").replace(/\/\*[\s\S]*?\*\//g, "").trim();
    expect(css.startsWith("@layer kauth {")).toBe(true);
    expect(css).toMatch(/\.page \[hidden\] \{\s*display: none !important;\s*\}/);
    let depth = 0;
    const closes = [...css].filter((char) => {
      if (char === "{") depth += 1;
      if (char === "}") depth -= 1;
      return char === "}" && depth === 0;
    });
    expect(closes).toHaveLength(1);
  });

  it("has a variable for each colour a scene receives", () => {
    const css = read("../src/login-base.css");
    for (const name of SCENE_TOKENS) expect(css).toContain(`--${name}: `);
  });
});

describe("login state", () => {
  it.each([
    [undefined, "form"],
    ["checking", "form"],
    ["form", "form"],
    ["working", "working"],
    ["completed", "working"],
    ["signed_in", "working"],
    ["cancelled", "cancelled"],
    ["rejected", "failed"],
    ["unavailable", "failed"],
    ["unchecked", "failed"],
    ["unsupported", "failed"],
    ["lost_answer", "failed"],
    ["failed", "failed"],
    ["signing_out", "failed"],
    ["sign_out_unconfirmed", "failed"],
  ])("maps %s to %s", (status, expected) => {
    expect(loginState(status)).toBe(expected);
  });
});
