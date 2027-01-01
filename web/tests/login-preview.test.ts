import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { lookHash, PREVIEW_STATES, readLook } from "../src/preview-look";
import { SIGN_IN_MESSAGES } from "../src/views/sign-in";

const source = readFileSync(
  fileURLToPath(new URL("../src/login-preview.ts", import.meta.url)),
  "utf8",
);

describe("the preview script", () => {
  it("imports nothing that could start a passkey or call the server", () => {
    const imports = [...source.matchAll(/^import (type )?[^;]*?from "([^"]+)";/gm)];
    const running = imports.filter(([, type]) => !type).map(([, , from]) => from);
    expect(running.sort()).toEqual([
      "./preview-colours",
      "./preview-look",
      "./scheme",
      "./views/sign-in",
    ]);
    expect(imports.filter(([, type]) => type).map(([, , from]) => from)).toEqual([
      "./sign-in-flow",
    ]);
    expect(source).not.toMatch(/import\(|fetch|XMLHttpRequest|navigator/);
  });

  it("shows the longest message of the form as the long error", () => {
    const notices = ["cancelled", "rejected", "unavailable", "lost_answer", "failed"] as const;
    const longest = Math.max(...notices.map((notice) => SIGN_IN_MESSAGES[notice].length));
    expect(source).toContain('long_error: { name: "form", notice: "lost_answer" }');
    expect(SIGN_IN_MESSAGES.lost_answer.length).toBe(longest);
  });
});

describe("the look in the fragment", () => {
  it.each(PREVIEW_STATES)("reads back %s in both schemes", (state) => {
    for (const scheme of ["light", "dark"] as const) {
      expect(readLook(lookHash({ state, scheme }))).toEqual({ state, scheme });
    }
  });

  it.each(["", "#", "#state=signed_in&scheme=sepia", "#other=1", "#state=%ZZ"])(
    "takes nothing unknown from %j",
    (hash) => {
      expect(readLook(hash)).toEqual({});
    },
  );
});
