import { join } from "node:path";
import { expect, type Page } from "@playwright/test";
import { THEME_MESSAGES } from "../../src/views/themes";
import { ORIGIN } from "./browser";

/** Text that is hard to read or partly out of its box, and controls under the corner marks. */
export function flaws(page: Page) {
  return page.evaluate(() => {
    type Colour = [number, number, number, number];
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 1;
    const context = canvas.getContext("2d", { willReadFrequently: true })!;
    const rgba = (colour: string): Colour => {
      context.clearRect(0, 0, 1, 1);
      context.fillStyle = colour;
      context.fillRect(0, 0, 1, 1);
      const [r, g, b, a] = context.getImageData(0, 0, 1, 1).data;
      return [r!, g!, b!, a! / 255];
    };
    const mix = (top: Colour, under: Colour, alpha = top[3]): Colour =>
      [0, 1, 2].map((i) => top[i]! * alpha + under[i]! * (1 - alpha)).concat(1) as Colour;
    const luminance = (colour: Colour) => {
      const [r, g, b] = colour.slice(0, 3).map((v) => {
        const c = v! / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
    };
    const ratio = (element: Element) => {
      const chain: Element[] = [];
      for (let e: Element | null = element; e; e = e.parentElement) chain.unshift(e);
      let background: Colour = [255, 255, 255, 1];
      let behind = background;
      let opacity = 1;
      for (const e of chain) {
        const style = getComputedStyle(e);
        if (Number(style.opacity) < 1) {
          behind = background;
          opacity *= Number(style.opacity);
        }
        background = mix(rgba(style.backgroundColor), background);
        // Graphite paints the left column behind the heading with a pseudo-element.
        const well = getComputedStyle(e, "::before");
        if (e.tagName === "MAIN" && element.tagName === "H1" && well.content !== "none") {
          background = mix(rgba(well.backgroundColor), background);
        }
      }
      let text = mix(rgba(getComputedStyle(element).color), background);
      text = mix(text, behind, opacity);
      background = mix(background, behind, opacity);
      const [low, high] = [luminance(text), luminance(background)].sort((a, b) => a - b);
      return (high! + 0.05) / (low! + 0.05);
    };

    const name = (e: Element) => `${e.tagName.toLowerCase()}${e.id ? `#${e.id}` : ""}`;
    const found: string[] = [];
    const boxes: [string, DOMRect][] = [];
    const panel = document.querySelector(".panel");
    for (const element of document.body.querySelectorAll("*")) {
      if (!element.checkVisibility({ visibilityProperty: true })) continue;
      if (element.closest("noscript, option, svg, [aria-hidden=true]")) continue;
      if (element.matches("input, select, button")) {
        boxes.push([name(element), element.getBoundingClientRect()]);
        if (element.scrollWidth > element.clientWidth + 1) found.push(`${name(element)} is cut`);
      }
      const texts = [...element.childNodes].filter((n) => n.nodeType === 3 && n.textContent!.trim());
      if (!texts.length && !element.matches("input, select")) continue;
      const contrast = ratio(element);
      if (contrast < 4.5) {
        const off = element.closest(":disabled") ? " disabled" : "";
        found.push(`${name(element)}${off} contrast ${contrast.toFixed(2)}`);
      }
      // A strip that scrolls, like the console's nav on a phone, hides nothing for good.
      let strip = element.parentElement;
      while (strip && getComputedStyle(strip).overflowX !== "auto") strip = strip.parentElement;
      for (const node of strip ? [] : texts) {
        const range = document.createRange();
        range.selectNodeContents(node);
        for (const rect of range.getClientRects()) {
          const outer = element.closest(".panel") ? panel!.getBoundingClientRect() : undefined;
          const left = outer?.left ?? 0;
          const right = Math.min(outer?.right ?? innerWidth, innerWidth);
          if (rect.left < left - 1 || rect.right > right + 1) found.push(`${name(element)} is cut`);
          if (outer && (rect.top < outer.top - 1 || rect.bottom > outer.bottom + 1)) {
            found.push(`${name(element)} is cut`);
          }
          // Tight display type has a font box far taller than its ink: a heading keeps the width
          // of its text and the height of its own box.
          const box = element.getBoundingClientRect();
          const area = element.matches("h1")
            ? new DOMRect(rect.x, box.y, rect.width, box.height)
            : rect;
          if (!element.matches(".mark, button")) boxes.push([name(element), area]);
        }
      }
    }
    const corners = ".page #scheme, .page .mark:not([aria-hidden=true])";
    for (const corner of document.querySelectorAll(corners)) {
      const a = corner.getBoundingClientRect();
      for (const [other, b] of boxes) {
        if (other === name(corner)) continue;
        if (a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom) {
          found.push(`${other} is under ${corner.id || corner.className}`);
        }
      }
    }
    return [...new Set(found)];
  });
}

/** Proofs are written only on request, so that a normal run leaves the repository alone. */
export async function proof(page: Page, file: string) {
  const dir = process.env.KAUTH_E2E_PROOFS;
  if (dir) await page.screenshot({ path: join(dir, file), fullPage: true });
}

/** Assigns a theme to an application, or to "default", as the administrator does. */
export async function assignTheme(admin: Page, key: string, theme: string) {
  await admin.goto(`${ORIGIN}/themes`);
  await admin.locator(`#use-${key}`).selectOption({ label: theme });
  await admin.locator(`#save-${key}`).click();
  await expect(admin.getByRole("status")).toHaveText(THEME_MESSAGES.saved);
}
