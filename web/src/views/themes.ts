import { svg } from "../svg";
import type { ThemeChoice, ThemeState } from "../themes-flow";
import type { ThemeOverviewResponse, ThemeResponse } from "../types/theme";
import { createWiringView, wiring } from "./wiring";

export const THEME_MESSAGES: Record<ThemeState["name"], string> = {
  checking: "Reading the themes.",
  ready: "",
  list_failed: "The themes could not be read. Reload the page to try again.",
  working: "Working.",
  saved: "Theme saved.",
  not_found: "That application or theme was not found.",
  unavailable: "The service is unavailable. Try again in a moment.",
  change_unknown: "The outcome is unknown. Check the choices before trying again.",
  session_ended_unknown: "Your session ended. Copy your text before you sign in again.",
};

/** A theme that was never published cannot be assigned. */
export const assignable = (themes: ThemeResponse[]) =>
  themes.filter((theme) => theme.state !== "draft");

export const STATE_LABELS: Record<ThemeResponse["state"], string> = {
  built_in: "Built in",
  draft: "Draft",
  published: "Published",
  changed: "Published, with changes",
};

const STALE_NOTE = "The choices may be out of date. Reload the page.";
const NAMED_USERS = 5;

export function statusText({ name, stale }: ThemeState): string {
  return stale ? `${THEME_MESSAGES[name]} ${STALE_NOTE}` : THEME_MESSAGES[name];
}

/** Who shows a theme, by its own choice or through the default. */
export function usedBy(overview: ThemeOverviewResponse, themeId: string): string {
  const fallback = overview.default_theme_id;
  const names = overview.applications
    .filter((application) => (application.theme_id ?? fallback) === themeId)
    .map((application) => application.name);
  const used = names.length ? `Used by ${listed(names)}.` : "No application uses it.";
  return themeId === fallback ? `Default. ${used}` : used;
}

function listed(names: string[]): string {
  const rest = names.length - NAMED_USERS;
  const shown = rest > 0 ? [...names.slice(0, NAMED_USERS), `${rest} more`] : names;
  return new Intl.ListFormat("en-GB").format(shown);
}

/**
 * Why the server would not delete this theme; empty when it would. Only an application's own
 * choice counts: one that follows the default goes with the default.
 */
export function keptBy(overview: ThemeOverviewResponse, themeId: string): string {
  const names = overview.applications
    .filter((application) => application.theme_id === themeId)
    .map((application) => application.name);
  const them = names.length === 1 ? "it" : "them";
  return [
    names.length
      ? `Used by ${listed(names)}. Give ${them} another theme to delete this one.`
      : "",
    themeId === overview.default_theme_id
      ? "It is the default theme. Choose another default to delete this one."
      : "",
  ]
    .filter(Boolean)
    .join(" ");
}

/** A line drawing of the sign-in page each theme makes; any other theme gets the form alone. */
export const PLATES: Record<string, string[]> = {
  nostromo: [
    "M0 46H120",
    "M0 58L22 50L38 56L60 47L84 57L104 51L120 55",
    "M0 68L30 62L56 68L90 60L120 67",
    "M46 18H74M46 26H74M50 34H70",
  ],
  graphite: ["M52 0V76", "M66 26H106M66 38H106M66 50H106", "M12 58H38"],
  poster: ["M63 0V76", "M12 34H104", "M12 48H38M12 57H38M12 66H38"],
  orchard: [
    "M16 8H62Q68 8 68 14V42Q68 48 62 48H16Q10 48 10 42V14Q10 8 16 8Z",
    "M0 72A10 10 0 0 1 20 72A14 14 0 0 1 48 72A10 10 0 0 1 68 72A16 16 0 0 1 100 72A10 10 0 0 1 120 72",
  ],
  ridge: [
    "M94 30A8 8 0 1 1 86 30",
    "M100 22A18 18 0 1 1 80 22",
    "M106 14A28 28 0 1 1 74 14",
    "M12 46H38M12 56H38M12 66H38",
  ],
  other: ["M40 26H80M40 38H80M40 50H80"],
};

export function createThemesView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const status = element<HTMLParagraphElement>("status");
  const management = element("management");
  const actions = element<HTMLFieldSetElement>("actions");
  const plates = element<HTMLUListElement>("themes");
  const uses = element<HTMLUListElement>("uses");
  const noApplications = element("no-applications");
  const draw = createWiringView(element("wiring"));
  let save: (choice: ThemeChoice) => void = () => {};
  let saving: HTMLSelectElement | undefined;
  let open: (themeId: string) => void = () => {};
  let chosen: string | undefined;
  let known: string[] = [];

  function text<K extends keyof HTMLElementTagNameMap>(tag: K, content: string) {
    const node = root.createElement(tag);
    node.textContent = content;
    return node;
  }

  function plate(theme: ThemeResponse, overview: ThemeOverviewResponse) {
    const drawing = svg(root, "svg", { viewBox: "0 0 120 76", "aria-hidden": "true" });
    const paths = Object.hasOwn(PLATES, theme.name) ? PLATES[theme.name] : PLATES.other;
    drawing.append(...paths.map((d) => svg(root, "path", { d })));
    const button = root.createElement("button");
    button.type = "button";
    button.dataset.theme = theme.theme_id;
    button.setAttribute("aria-pressed", String(theme.theme_id === chosen));
    button.addEventListener("click", () => open(theme.theme_id));
    button.append(drawing, text("strong", theme.name), text("span", STATE_LABELS[theme.state]));
    const used = text("p", usedBy(overview, theme.theme_id));
    used.id = `used-${theme.theme_id}`;
    button.setAttribute("aria-describedby", used.id);
    const item = root.createElement("li");
    item.append(button, used);
    return item;
  }

  function row(clientId: string | null) {
    const key = clientId ?? "default";
    const item = root.createElement("li");
    item.dataset.key = key;
    const label = text("label", "Default");
    label.id = `use-name-${key}`;
    label.htmlFor = `use-${key}`;
    const select = root.createElement("select");
    select.id = `use-${key}`;
    const button = text("button", "Save");
    button.type = "button";
    button.id = `save-${key}`;
    button.setAttribute("aria-labelledby", `${button.id} ${label.id}`);
    const mark = () => button.classList.toggle("clean", select.value === item.dataset.saved);
    select.addEventListener("change", mark);
    button.addEventListener("click", () => {
      saving = select;
      save({ clientId, themeId: select.value === "" ? null : select.value });
    });
    item.append(label, select, button);
    return { item, label, select, mark };
  }

  const rows = new Map<string | null, ReturnType<typeof row>>();

  function fill(
    clientId: string | null,
    name: string,
    saved: string,
    themes: ThemeResponse[],
  ): HTMLLIElement {
    const { item, label, select, mark } = rows.get(clientId) ?? row(clientId);
    const touched = rows.has(clientId) && select.value !== item.dataset.saved;
    // A choice whose theme is gone falls back to what is saved.
    const kept = touched && (select.value === "" || themes.some((t) => t.theme_id === select.value));
    const value = kept ? select.value : saved;
    rows.set(clientId, { item, label, select, mark });
    label.textContent = name;
    const options = themes.map((theme) => new Option(theme.name, theme.theme_id));
    if (clientId !== null) options.unshift(new Option("Same as default", ""));
    select.replaceChildren(...options);
    select.value = value;
    item.dataset.saved = saved;
    mark();
    return item;
  }

  return {
    onSave(handler: (choice: ThemeChoice) => void) {
      save = handler;
    },
    onOpen(handler: (themeId: string) => void) {
      open = handler;
    },
    /** Marks the plate of the theme in the editor, and keeps it over redraws. */
    choose(themeId?: string) {
      chosen = themeId;
      for (const button of plates.querySelectorAll("button")) {
        button.setAttribute("aria-pressed", String(button.dataset.theme === themeId));
      }
    },
    themeIds: () => known,
    show(state: ThemeState, announce = false) {
      actions.disabled = state.name === "checking" || state.name === "working";
      status.textContent = statusText(state);
      status.dataset.state = state.name;
      // Back to the row that was saved; the status region announces the outcome by itself.
      // Not if the user moved on, to the editor: their keys would change the select.
      const at = root.activeElement;
      const free = !at || at === root.body || actions.contains(at);
      if (announce && free) (saving?.isConnected ? saving : status).focus();
    },
    showOverview(overview?: ThemeOverviewResponse) {
      management.hidden = overview === undefined;
      draw(overview && wiring(overview));
      if (!overview) {
        rows.clear();
        plates.replaceChildren();
        uses.replaceChildren();
        known = [];
        return;
      }
      const { themes, applications, default_theme_id } = overview;
      known = themes.map((theme) => theme.theme_id);
      // A redraw can come from an autosave, and moving the nodes drops the focus.
      const focused = root.activeElement as HTMLElement | null;
      const theme = focused?.dataset?.theme;
      const usable = assignable(themes);
      plates.replaceChildren(...themes.map((each) => plate(each, overview)));
      uses.replaceChildren(
        fill(null, "Default", default_theme_id, usable),
        ...applications.map((a) => fill(a.client_id, a.name, a.theme_id ?? "", usable)),
      );
      noApplications.hidden = applications.length !== 0;
      if (theme) plates.querySelector<HTMLElement>(`[data-theme="${CSS.escape(theme)}"]`)?.focus();
      else if (focused && focused !== root.activeElement && focused.isConnected) focused.focus();
    },
  };
}
