import type { LoginState } from "./login-state";

export type SceneState = LoginState | "denied";

export const SCENE_TOKENS = ["bg", "ink", "muted", "line", "field", "accent", "accent-ink"] as const;

export interface SceneView {
  state: SceneState;
  reducedMotion: boolean;
  tokens: Record<(typeof SCENE_TOKENS)[number], string>;
}

const ADDRESS = /^\/theme-files\/[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\/scene$/;
const REMOVED = "kauth-scene-removed:";
const TICK_MS = 500;
const LATE_MS = 200;
const WINDOW_MS = 5000;
const LATE_LIMIT = 4;

// sessionStorage throws in an opaque document.
function wasRemoved(address: string): boolean {
  try {
    return sessionStorage.getItem(REMOVED + address) !== null;
  } catch {
    return false;
  }
}

function noteRemoved(address: string) {
  try {
    sessionStorage.setItem(REMOVED + address, "1");
  } catch {
    // The scene then starts again on the next load.
  }
}

// A heavy scene stops or slows painting, while the timers of the page still run.
function watch(page: Element, remove: () => void) {
  let asked: number | undefined;
  let late: number[] = [];
  const reset = () => {
    asked = undefined;
    late = [];
  };
  document.addEventListener("visibilitychange", reset);
  // A framed page scrolled off screen gets no frames. Never for a page of its own, where the
  // style of a theme could move the page away and turn the watchdog off.
  let shown = true;
  const screen =
    parent === window
      ? undefined
      : new IntersectionObserver((entries) => {
          shown = entries.at(-1)?.isIntersecting ?? shown;
        });
  screen?.observe(page);
  const timer = setInterval(() => {
    if (document.hidden || !shown) return reset();
    const now = performance.now();
    if (asked !== undefined && now - asked > LATE_MS) late.push(now);
    if (asked === undefined) {
      const mine = (asked = now);
      requestAnimationFrame(() => {
        if (asked !== mine) return;
        const answered = performance.now();
        if (answered - mine > LATE_MS) late.push(answered);
        asked = undefined;
      });
    }
    late = late.filter((at) => now - at < WINDOW_MS);
    if (late.length < LATE_LIMIT) return;
    clearInterval(timer);
    document.removeEventListener("visibilitychange", reset);
    screen?.disconnect();
    remove();
  }, TICK_MS);
}

function sceneView(page: HTMLElement, reducedMotion: boolean): SceneView {
  // light-dark() does not resolve in a custom property, only in a colour that uses it.
  const probe = document.createElement("i");
  probe.hidden = true;
  page.append(probe);
  const tokens = Object.fromEntries(
    SCENE_TOKENS.map((name) => {
      probe.style.color = `var(--${name})`;
      return [name, getComputedStyle(probe).color];
    }),
  ) as SceneView["tokens"];
  probe.remove();
  return { state: page.dataset.state as SceneState, reducedMotion, tokens };
}

function mount(page: HTMLElement, address: string) {
  const frame = document.createElement("iframe");
  frame.id = "scene";
  frame.setAttribute("sandbox", "allow-scripts");
  frame.inert = true;
  frame.src = address;

  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  // The frame has an opaque origin, which has no name to target.
  const send = () => frame.contentWindow?.postMessage(sceneView(page, calm.matches), "*");

  addEventListener("message", (event) => {
    if (event.source !== frame.contentWindow || event.data !== "ready") return;
    if (frame.dataset.ready !== undefined) return;
    frame.dataset.ready = "";
    send();
    new MutationObserver(send).observe(page, { attributeFilter: ["data-state"] });
    document.documentElement.addEventListener("schemechange", send);
    calm.addEventListener("change", send);
  });
  page.append(frame);

  watch(page, () => {
    frame.remove();
    noteRemoved(address);
  });
}

if (typeof document !== "undefined") {
  const page = document.querySelector<HTMLElement>(".page");
  // Only the server writes into the head: a layout of a theme cannot name a scene.
  const address = document.querySelector<HTMLMetaElement>("head > meta[name=kauth-scene]")?.content;
  if (page && address && ADDRESS.test(address) && !wasRemoved(address)) mount(page, address);
}
