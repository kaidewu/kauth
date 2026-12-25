import type { AccessGraph, AccessNode, AccessView, Subject } from "../access";
import { svg } from "../svg";

const MOST_INNER = 8;
const MOST_OUTER = 12;
const CENTRE = { x: 50, y: 46 };
const MESSAGES = {
  reading: "Reading the access.",
  failed: "The access could not be read.",
  too_many: "There are too many groups and applications to draw the access here.",
};

export interface Placed extends AccessNode {
  x: number;
  y: number;
}

/** Linked nodes first, so that a cut drawing keeps what matters. */
const cut = (nodes: AccessNode[], most: number) =>
  [...nodes].sort((a, b) => Math.sign(b.via.length) - Math.sign(a.via.length)).slice(0, most);

function ring(nodes: AccessNode[], start: number, rx: number, ry: number): Placed[] {
  return nodes.map((node, i) => {
    const angle = ((start + (360 / nodes.length) * i) * Math.PI) / 180;
    return { ...node, x: CENTRE.x + rx * Math.cos(angle), y: CENTRE.y + ry * Math.sin(angle) };
  });
}

/** Positions in percent of the drawing, and the lines between them. */
export function layOut({ hub, inner, outer }: AccessGraph) {
  const near = ring(cut(inner, MOST_INNER), -150, 20, 21);
  const crowded = inner.length === outer.length || inner.length > 3;
  const far = ring(cut(outer, MOST_OUTER), crowded ? -105 : -80, 38, 36);
  const points = new Map([...near, { ...hub, ...CENTRE }].map((node) => [node.id, node]));
  const beams = [...near, ...far].flatMap((node) =>
    node.via.flatMap((id) => {
      const from = points.get(id);
      return from ? [`M${from.x} ${from.y}L${node.x} ${node.y}`] : [];
    }),
  );
  const partial = near.length < inner.length || far.length < outer.length;
  return { near, far, beams, partial };
}

export function createOrbitView(root: Document): AccessView {
  const plot = root.getElementById("orbit") as HTMLElement;
  const reach = root.getElementById("reach") as HTMLElement;
  let drawn = "";

  function mark(node: Subject & { name: string }, role: string, x: number, y: number, i: number) {
    const item = root.createElement("span");
    item.className = `node ${role}`;
    item.dataset.kind = node.kind;
    item.style.setProperty("--x", `${x}%`);
    item.style.setProperty("--y", `${y}%`);
    item.style.setProperty("--i", String(i));
    const dot = root.createElement("i");
    if (node.kind !== "group" || role === "hub") dot.textContent = node.name.charAt(0).toUpperCase();
    item.append(dot);
    if (role !== "hub") {
      const label = root.createElement("b");
      label.textContent = node.name;
      item.append(label);
    }
    return item;
  }

  function rings(beams: string[]) {
    const drawing = svg(root, "svg", { viewBox: "0 0 100 100", preserveAspectRatio: "none" });
    const oval = (name: string, rx: number, ry: number) =>
      svg(root, "ellipse", { class: name, cx: CENTRE.x, cy: CENTRE.y, rx, ry });
    drawing.append(
      oval("ring", 20, 21),
      oval("ring far", 38, 36),
      oval("ring edge", 46, 43.5),
      svg(root, "path", { class: "beam", d: beams.join("") }),
    );
    return drawing;
  }

  function draw(graph: AccessGraph) {
    const { near, far, beams, partial } = layOut(graph);
    const nodes = [...near, ...far].map((node, i) =>
      mark(node, node.via.length ? "on" : "off", node.x, node.y, i + 2),
    );
    plot.classList.toggle("fresh", drawn !== graph.hub.id);
    plot.replaceChildren(rings(beams), mark(graph.hub, "hub", CENTRE.x, CENTRE.y, 0), ...nodes);
    drawn = graph.hub.id;
    reach.textContent = graph.sentence + (partial ? " The drawing shows only part." : "");
  }

  return {
    show(subject, answer) {
      plot.hidden = answer === "too_many" || answer === "failed";
      if (typeof answer === "object") return draw(answer);
      // After a change the old drawing stays until the new one is read.
      if (!answer && subject && subject.id === drawn) return;
      drawn = "";
      plot.replaceChildren();
      reach.textContent = subject ? MESSAGES[answer ?? "reading"] : "";
    },
  };
}
