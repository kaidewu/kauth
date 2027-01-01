import { svg } from "../svg";
import type { ThemeOverviewResponse } from "../types/theme";

/** Beyond this the drawing is a thicket, and the rows below say the same. */
export const WIRING_LIMIT = 60;

export interface Wire {
  key: string;
  path: string;
  /** Solid for an own choice, dashed for the default. */
  own: boolean;
}

export interface Wiring {
  /** The default first, then the applications. */
  rows: string[];
  /** The themes in use. */
  themes: string[];
  wires: Wire[];
}

/** In a box 100 wide and one unit high for each row. */
export function wiring(overview: ThemeOverviewResponse): Wiring | undefined {
  const { applications, default_theme_id: fallback } = overview;
  if (applications.length === 0 || applications.length > WIRING_LIMIT) return undefined;
  const used = new Set([fallback, ...applications.map((a) => a.theme_id ?? fallback)]);
  const themes = overview.themes.filter((theme) => used.has(theme.theme_id));
  const rows = ["Default", ...applications.map((application) => application.name)];
  const round = (value: number) => Math.round(value * 1000) / 1000;
  const at = (themeId: string) => {
    const index = themes.findIndex((theme) => theme.theme_id === themeId);
    return round(((index + 0.5) * rows.length) / themes.length);
  };
  const wires = applications.map(({ client_id, theme_id }, index) => {
    const from = `M0 ${index + 1.5}`;
    return theme_id === null
      ? { key: client_id, path: `${from} L50 0.5`, own: false }
      : { key: client_id, path: `${from} L100 ${at(theme_id)}`, own: true };
  });
  wires.unshift({ key: "default", path: `M0 0.5 L50 0.5 L100 ${at(fallback)}`, own: false });
  return { rows, themes: themes.map((theme) => theme.name), wires };
}

export function createWiringView(container: HTMLElement) {
  const root = container.ownerDocument;
  const column = (name: string) => {
    const list = root.createElement("ul");
    list.className = name;
    return list;
  };
  const rows = column("from");
  const themes = column("to");
  const plot = svg(root, "svg", { preserveAspectRatio: "none" });
  container.replaceChildren(rows, plot, themes);
  // Kept between drawings so that a line can move from where it was.
  const paths = new Map<string, SVGPathElement>();

  const items = (names: string[]) =>
    names.map((name) => {
      const item = root.createElement("li");
      item.textContent = name;
      return item;
    });

  function move(path: SVGPathElement, to: string): void {
    const from = path.getAttribute("d");
    path.setAttribute("d", to);
    if (!from || from === to || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    // Where `d` is not animatable the line jumps.
    path.animate?.([{ d: `path("${from}")` }, { d: `path("${to}")` }], {
      duration: 420,
      easing: "cubic-bezier(0.22, 0.9, 0.24, 1)",
    });
  }

  return (drawing?: Wiring) => {
    container.hidden = drawing === undefined;
    if (!drawing) paths.clear();
    rows.replaceChildren(...items(drawing?.rows ?? []));
    themes.replaceChildren(...items(drawing?.themes ?? []));
    plot.setAttribute("viewBox", `0 0 100 ${drawing?.rows.length ?? 1}`);
    const drawn = (drawing?.wires ?? []).map((wire) => {
      const path = paths.get(wire.key) ?? svg(root, "path", {});
      paths.set(wire.key, path);
      path.setAttribute("class", wire.own ? "own" : "follows");
      return { path, to: wire.path };
    });
    plot.replaceChildren(...drawn.map(({ path }) => path));
    for (const { path, to } of drawn) move(path, to);
  };
}
