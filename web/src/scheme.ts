import { svg } from "./svg";

export type Scheme = "light" | "dark";

const KEY = "kauth-scheme";
const SUN =
  "M16.2 12a4.2 4.2 0 1 1-8.4 0 4.2 4.2 0 0 1 8.4 0ZM12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M5.3 18.7l1.4-1.4M17.3 6.7l1.4-1.4";
const MOON = "M20.5 14.2A8.6 8.6 0 0 1 9.8 3.5a8.6 8.6 0 1 0 10.7 10.7Z";

export const otherScheme = (scheme: Scheme): Scheme => (scheme === "dark" ? "light" : "dark");
export const schemeLabel = (scheme: Scheme) => `Switch to ${otherScheme(scheme)} theme`;

/** The choice made on this page or before, otherwise the system's. */
export function currentScheme(chosen: string, systemIsDark: boolean): Scheme {
  if (chosen === "light" || chosen === "dark") return chosen;
  return systemIsDark ? "dark" : "light";
}

function mountToggle(button: HTMLButtonElement) {
  const root = document.documentElement;
  const system = matchMedia("(prefers-color-scheme: dark)");
  const current = () => currentScheme(root.style.colorScheme, system.matches);
  const icon = svg(document, "svg", { viewBox: "0 0 24 24", "aria-hidden": "true" });
  const path = svg(document, "path", {});
  icon.append(path);
  button.append(icon);

  function paint() {
    path.setAttribute("d", current() === "dark" ? SUN : MOON);
    button.setAttribute("aria-label", schemeLabel(current()));
    root.dispatchEvent(new Event("schemechange"));
  }

  button.addEventListener("click", () => {
    const next = otherScheme(current());
    const apply = () => {
      root.style.colorScheme = next;
      paint();
    };
    try {
      localStorage.setItem(KEY, next);
    } catch {
      // Storage is blocked: the choice lasts until the page is left.
    }
    const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (still || !document.startViewTransition) apply();
    else document.startViewTransition(apply);
  });
  system.addEventListener("change", paint);
  paint();
  repaint = paint;
}

let repaint: (() => void) | undefined;

/** Shows a scheme without remembering it. Nothing to do on a page without the button. */
export function setScheme(scheme: Scheme) {
  if (!repaint) return;
  document.documentElement.style.colorScheme = scheme;
  repaint();
}

const button = typeof document === "undefined" ? null : document.getElementById("scheme");
if (button) mountToggle(button as HTMLButtonElement);
