// What the preview tells the console about the colours and the radius its page resolves.

export const COLOURS = ["bg", "ink", "accent", "accent-ink", "field"] as const;
export type ColourName = (typeof COLOURS)[number];
export type Scheme = "light" | "dark";

export interface Resolved {
  light: Record<ColourName, string>;
  dark: Record<ColourName, string>;
  radius: number | null;
}

const MAX_RESOLVED_RADIUS = 9999;

/** Reads through real properties: `light-dark()` stays unresolved in a custom one. */
export function readResolved(page: HTMLElement): Resolved {
  const document = page.ownerDocument;
  const root = document.documentElement;
  const probe = document.createElement("i");
  probe.hidden = true;
  probe.style.transition = "none";
  probe.style.borderTopLeftRadius = "var(--radius)";
  page.append(probe);
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 1;
  const pen = canvas.getContext("2d", { willReadFrequently: true })!;

  const computed = (name: ColourName) => {
    probe.style.color = `var(--${name})`;
    return getComputedStyle(probe).color;
  };
  // Painted one over another, so that a transparent colour gives what is seen.
  const seen = (...names: ColourName[]) => {
    pen.fillStyle = "#ffffff";
    pen.fillRect(0, 0, 1, 1);
    for (const name of names) {
      pen.fillStyle = computed(name);
      pen.fillRect(0, 0, 1, 1);
    }
    const pixel = [...pen.getImageData(0, 0, 1, 1).data.slice(0, 3)];
    return `#${pixel.map((part) => part.toString(16).padStart(2, "0")).join("")}`;
  };
  const colours = (scheme: Scheme): Record<ColourName, string> => {
    root.style.colorScheme = scheme;
    return {
      bg: seen("bg"),
      ink: seen("bg", "ink"),
      accent: seen("bg", "accent"),
      "accent-ink": seen("bg", "accent", "accent-ink"),
      field: seen("bg", "field"),
    };
  };

  const before = root.style.colorScheme;
  try {
    const radius = /^([\d.]+)px$/.exec(getComputedStyle(probe).borderTopLeftRadius);
    return {
      light: colours("light"),
      dark: colours("dark"),
      radius: radius ? Math.min(Math.round(Number(radius[1])), MAX_RESOLVED_RADIUS) : null,
    };
  } finally {
    root.style.colorScheme = before;
    probe.remove();
  }
}

const record = (data: unknown, keys: readonly string[]): Record<string, unknown> | undefined =>
  typeof data === "object" &&
  data !== null &&
  !Array.isArray(data) &&
  Object.keys(data).length === keys.length &&
  keys.every((key) => Object.hasOwn(data, key))
    ? (data as Record<string, unknown>)
    : undefined;

function parseScheme(data: unknown): Record<ColourName, string> | undefined {
  const found = record(data, COLOURS);
  const colour = (value: unknown) => typeof value === "string" && /^#[0-9a-f]{6}$/.test(value);
  return found && COLOURS.every((name) => colour(found[name]))
    ? (Object.fromEntries(COLOURS.map((name) => [name, found[name]])) as Record<ColourName, string>)
    : undefined;
}

/** A message from a frame, or `undefined` unless every part of it is what is expected. */
export function parseResolved(data: unknown): Resolved | undefined {
  const found = record(data, ["light", "dark", "radius"]);
  if (!found) return undefined;
  const light = parseScheme(found.light);
  const dark = parseScheme(found.dark);
  const { radius } = found;
  const whole =
    radius === null ||
    (typeof radius === "number" &&
      Number.isInteger(radius) &&
      radius >= 0 &&
      radius <= MAX_RESOLVED_RADIUS);
  return light && dark && whole ? { light, dark, radius } : undefined;
}

function luminance(colour: string): number {
  const [red, green, blue] = [1, 3, 5].map((at) => {
    const part = parseInt(colour.slice(at, at + 2), 16) / 255;
    return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

/** The WCAG contrast of two `#rrggbb`, from 1 to 21. */
export function contrast(one: string, other: string): number {
  const [low, high] = [luminance(one), luminance(other)].sort((a, b) => a - b);
  return (high + 0.05) / (low + 0.05);
}
