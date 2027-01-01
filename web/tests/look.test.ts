import { describe, expect, it } from "vitest";
import { currentScheme, schemeLabel, setScheme } from "../src/scheme";
import { moodOf } from "../src/scene";
import { traceCount, tracePositions } from "../src/views/trace";
import type { AuditEventResponse } from "../src/types/audit";

describe("theme", () => {
  it("follows the system until one is chosen", () => {
    expect(currentScheme("", true)).toBe("dark");
    expect(currentScheme("", false)).toBe("light");
    expect(currentScheme("light", true)).toBe("light");
    expect(currentScheme("anything else", false)).toBe("light");
    expect(schemeLabel("dark")).toBe("Switch to light theme");
  });

  it("sets nothing on a page without the button", () => {
    expect(() => setScheme("dark")).not.toThrow();
  });
});

describe("sign-in scene", () => {
  it("follows the message on screen", () => {
    expect(["working", "completed", "registered", "cancelled", "form", undefined].map(moodOf)).toEqual(
      ["waiting", "arrived", "arrived", "lost", "idle", "idle"],
    );
  });
});

describe("event trace", () => {
  it("spreads the events and survives one, or several at the same time", () => {
    expect(tracePositions([20, 10, 0])).toEqual([96, 50, 4]);
    expect(tracePositions([5])).toEqual([4]);
    expect(tracePositions([5, 5])).toEqual([4, 4]);
  });

  it("counts the denied ones in words", () => {
    const events = [{ outcome: "denied" }, { outcome: "success" }] as AuditEventResponse[];
    expect(traceCount(events)).toBe("2 events shown, 1 denied.");
    expect(traceCount(events.slice(1))).toBe("1 event shown, 0 denied.");
  });
});
