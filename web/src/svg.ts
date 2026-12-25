/** Built with the DOM because the pages never parse markup from script. */
export function svg<K extends keyof SVGElementTagNameMap>(
  root: Document,
  tag: K,
  attributes: Record<string, string | number>,
): SVGElementTagNameMap[K] {
  const node = root.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, String(value));
  return node;
}
