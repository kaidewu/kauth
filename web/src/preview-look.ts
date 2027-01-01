import type { Scheme } from "./scheme";

export const PREVIEW_STATES = ["form", "working", "cancelled", "long_error", "denied"] as const;

export interface PreviewLook {
  state: (typeof PREVIEW_STATES)[number];
  scheme: Scheme;
}

export const lookHash = (look: PreviewLook) => `#state=${look.state}&scheme=${look.scheme}`;

/** Only known values: the fragment of an address is anybody's to write. */
export function readLook(hash: string): Partial<PreviewLook> {
  const given = new URLSearchParams(hash.slice(1));
  const state = PREVIEW_STATES.find((known) => known === given.get("state"));
  const scheme = (["light", "dark"] as const).find((known) => known === given.get("scheme"));
  return { ...(state && { state }), ...(scheme && { scheme }) };
}
