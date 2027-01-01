import { describe, expect, it } from "vitest";
import { contrast, parseResolved } from "../src/preview-colours";
import { readSettings, settingsText } from "../src/theme-upload";
import { contrastWarning } from "../src/views/theme-basics";

const scheme = () => ({
  bg: "#ffffff",
  ink: "#000000",
  accent: "#1f3a2e",
  "accent-ink": "#ffffff",
  field: "#eeeeee",
});
const message = () => ({ light: scheme(), dark: scheme(), radius: 6 as number | null });

describe("a message of the preview", () => {
  it("is read when every part of it is expected", () => {
    expect(parseResolved(message())).toEqual(message());
    for (const radius of [null, 0, 9999]) {
      expect(parseResolved({ ...message(), radius })?.radius).toBe(radius);
    }
  });

  const light = (change: object) => ({ ...message(), light: { ...scheme(), ...change } });
  const without = { ...scheme() } as Record<string, string>;
  delete without.field;

  it.each([
    null,
    "",
    7,
    [],
    {},
    { light: scheme(), dark: scheme() },
    { ...message(), extra: 1 },
    { ...message(), dark: null },
    { ...message(), dark: [] },
    { ...message(), dark: without },
    { ...message(), dark: { ...without, other: "#000000" } },
    { ...message(), radius: -1 },
    { ...message(), radius: 1.5 },
    { ...message(), radius: 10000 },
    { ...message(), radius: "6" },
    light({ extra: "#000000" }),
    light({ bg: "#fff" }),
    light({ bg: "#FFFFFF" }),
    light({ bg: "red" }),
    light({ bg: 0 }),
    light({ bg: "#000000;}<img src=x onerror=alert(1)>" }),
  ])("is dropped whole: %j", (data) => {
    expect(parseResolved(data)).toBeUndefined();
  });
});

describe("contrast", () => {
  it("is the ratio of WCAG, in either order and case", () => {
    expect(contrast("#000000", "#ffffff")).toBeCloseTo(21, 5);
    expect(contrast("#FFFFFF", "#000000")).toBeCloseTo(21, 5);
    expect(contrast("#777777", "#ffffff")).toBeCloseTo(4.48, 2);
    expect(contrast("#123456", "#123456")).toBe(1);
  });

  it("warns under 4.5 in either scheme, with both numbers rounded down", () => {
    expect(contrastWarning(4.5, 21)).toBe("");
    expect(contrastWarning(4.499, 8.19)).toBe(
      "Low contrast between the button and its text: 4.4 in light, 8.1 in dark. " +
        "The minimum is 4.5. You can still publish.",
    );
    expect(contrastWarning(21, 1)).toContain("21.0 in light, 1.0 in dark");
  });
});

describe("the text of theme.json", () => {
  it("is written one way, without what is unset, and read back", () => {
    expect(settingsText(readSettings("{}"))).toBe('{"tokens":{}}');
    const text = settingsText(
      readSettings(
        '{"tokens":{"radius":0,"accent-ink":{"dark":"#0A0b0c"},"bg":{"light":"#111111"}},"name":"a"}',
      ),
    );
    expect(text).toBe(
      '{"name":"a","tokens":{"bg":{"light":"#111111"},"accent-ink":{"dark":"#0A0b0c"},"radius":0}}',
    );
    expect(settingsText(readSettings(text))).toBe(text);
    expect(settingsText(readSettings("not json"))).toBe('{"tokens":{}}');
  });
});
