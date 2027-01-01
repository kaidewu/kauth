import { COLOURS, contrast, type ColourName, type Resolved, type Scheme } from "../preview-colours";
import { readSettings, settingsKey, settingsText } from "../theme-upload";
import type { ThemeSettingsResponse } from "../types/theme";

const LABELS: Record<ColourName, string> = {
  bg: "Background",
  ink: "Text",
  accent: "Button",
  "accent-ink": "Button text",
  field: "Field",
};
const SCHEMES = ["light", "dark"] as const;
const MAX_RADIUS = 24;
const MIN_CONTRAST = 4.5;
export const NOT_READ = "Not read yet";
export const FROM_THEME = "From theme.css";
export const RADIUS_RANGE = `Use 0 to ${MAX_RADIUS}.`;

/** Rounded down, so that a value under the minimum never reads as the minimum. */
const shown = (ratio: number) => (Math.floor(ratio * 10) / 10).toFixed(1);

export function contrastWarning(light: number, dark: number): string {
  if (light >= MIN_CONTRAST && dark >= MIN_CONTRAST) return "";
  return (
    `Low contrast between the button and its text: ${shown(light)} in light, ` +
    `${shown(dark)} in dark. The minimum is ${MIN_CONTRAST}. You can still publish.`
  );
}

/** What the preview said, less what was cleared since. */
interface Known {
  light: Partial<Record<ColourName, string>>;
  dark: Partial<Record<ColourName, string>>;
  radius?: number | null;
}

const nothing = (): Known => ({ light: {}, dark: {} });

export function createThemeBasicsView(root: Document, edit: (text: string) => void) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const make = <K extends keyof HTMLElementTagNameMap>(tag: K, set: object) =>
    Object.assign(root.createElement(tag), set) as HTMLElementTagNameMap[K];
  const warning = element("contrast");
  const radius = element<HTMLInputElement>("radius");
  const radiusState = element("radius-state");
  const radiusError = element("radius-error");
  const radiusClear = element<HTMLButtonElement>("radius-clear");
  let settings: ThemeSettingsResponse = readSettings("{}");
  let known = nothing();
  let readOnly = false;
  // While something is typed in the box, nothing else writes to it.
  let typing = false;
  // What was there before the typing: "25" passes through 2, which is not what was meant.
  let before: number | null = null;

  const rows = SCHEMES.flatMap((scheme) =>
    COLOURS.map((name) => {
      const id = `${scheme}-${name}`;
      const label = make("label", { htmlFor: `colour-${id}`, textContent: LABELS[name] });
      const input = make("input", { id: `colour-${id}`, type: "color" });
      const state = make("span", { id: `state-${id}`, className: "muted" });
      input.setAttribute("aria-describedby", state.id);
      const clear = make("button", { id: `clear-${id}`, type: "button", textContent: "Clear" });
      clear.setAttribute("aria-label", `Clear ${LABELS[name].toLowerCase()}, ${scheme}`);
      const row = make("div", { className: "swatch" });
      row.append(label, input, state, clear);
      element(`basics-${scheme}`).append(row);
      input.addEventListener("input", () => set(scheme, name, input.value));
      clear.addEventListener("click", () => {
        delete known[scheme][name];
        set(scheme, name, null);
        input.focus();
      });
      return { scheme, name, input, state, clear };
    }),
  );

  function set(scheme: Scheme, name: ColourName, value: string | null): void {
    if (readOnly) return;
    const key = settingsKey(name);
    settings = { ...settings, [key]: { ...settings[key], [scheme]: value } };
    save();
  }

  function setRadius(value: number | null): void {
    if (readOnly) return;
    if (value === null) known.radius = undefined;
    settings = { ...settings, radius: value };
    save();
  }

  function save(): void {
    render();
    edit(settingsText(settings));
  }

  function refuse(message: string): void {
    // The same text written again would be announced again.
    if (radiusError.textContent !== message) radiusError.textContent = message;
    if (message) radius.setAttribute("aria-invalid", "true");
    else radius.removeAttribute("aria-invalid");
  }

  const value = (scheme: Scheme, name: ColourName) =>
    settings[settingsKey(name)][scheme] ?? known[scheme][name];

  function renderContrast(): void {
    const ratios = SCHEMES.map((scheme) => {
      const button = value(scheme, "accent");
      const text = value(scheme, "accent-ink");
      return button && text ? contrast(button, text) : undefined;
    });
    const [light, dark] = ratios;
    const message =
      readOnly || light === undefined || dark === undefined ? "" : contrastWarning(light, dark);
    // The same text written again would be announced again.
    if (warning.textContent !== message) warning.textContent = message;
  }

  function renderRadius(): void {
    const set = settings.radius;
    const found = known.radius;
    radius.disabled = readOnly;
    radiusClear.hidden = readOnly || set === null;
    if (set !== null) radiusState.textContent = `${set} px`;
    else if (found === undefined) radiusState.textContent = NOT_READ;
    else if (found !== null && found > MAX_RADIUS) {
      radiusState.textContent = `${FROM_THEME}: ${found} px`;
    } else radiusState.textContent = FROM_THEME;
    if (typing) return;
    const held = set ?? (found != null && found <= MAX_RADIUS ? found : null);
    radius.value = held === null ? "" : String(held);
  }

  function render(): void {
    for (const { scheme, name, input, state, clear } of rows) {
      const set = settings[settingsKey(name)][scheme];
      input.value = value(scheme, name) ?? "#000000";
      input.disabled = readOnly;
      state.textContent = set ?? (known[scheme][name] ? FROM_THEME : NOT_READ);
      clear.hidden = readOnly || set === null;
    }
    renderRadius();
    renderContrast();
  }

  function settle(): void {
    typing = false;
    refuse("");
  }

  radius.addEventListener("input", () => {
    if (!typing) before = settings.radius;
    typing = true;
    const number = Number(radius.value);
    const empty = radius.value === "" && !radius.validity.badInput;
    const fits = radius.value !== "" && Number.isInteger(number);
    if (empty) {
      refuse("");
      setRadius(null);
    } else if (fits && number >= 0 && number <= MAX_RADIUS) {
      refuse("");
      setRadius(number);
    } else {
      refuse(RADIUS_RANGE);
      if (settings.radius !== before && !readOnly) {
        settings = { ...settings, radius: before };
        save();
      }
    }
  });
  radius.addEventListener("blur", () => {
    // A refused value stays to be corrected.
    if (radiusError.textContent) return;
    typing = false;
    renderRadius();
  });
  radiusClear.addEventListener("click", () => {
    settle();
    setRadius(null);
    radius.focus();
  });

  return {
    show(found: ThemeSettingsResponse, builtIn: boolean): void {
      const same = settingsText(found) === settingsText(settings);
      settings = found;
      readOnly = builtIn;
      if (!same) settle();
      render();
    },
    /** `undefined` when there is no preview to have read it from. */
    resolved(found?: Resolved): void {
      known = found
        ? { light: { ...found.light }, dark: { ...found.dark }, radius: found.radius }
        : nothing();
      render();
    },
    /** Another theme: nothing of the one before is kept. */
    clear(): void {
      settings = readSettings("{}");
      known = nothing();
      settle();
      render();
    },
  };
}
