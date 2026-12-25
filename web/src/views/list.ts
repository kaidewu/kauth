/** Marks the row whose record is on screen. */
export function markCurrent(list: HTMLElement, id?: string) {
  for (const button of list.querySelectorAll("button")) {
    if (button.id === id) button.setAttribute("aria-current", "true");
    else button.removeAttribute("aria-current");
  }
}
