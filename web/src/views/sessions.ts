import type { SessionPanel } from "../console-flow";
import type { AccountSessionResponse } from "../types/account";
import { timeLine } from "./time";

/** Revoking the own session would be signing out, which has its own button. */
export const canRevoke = (session: AccountSessionResponse) => !session.current;

export function createSessionsView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const panel = element("session-panel");
  const none = element("no-sessions");
  const list = element<HTMLUListElement>("sessions");
  let revoke: (sessionId: string) => void = () => {};

  function item(session: AccountSessionResponse) {
    const row = root.createElement("li");
    const client = root.createElement("strong");
    client.id = `client-${session.id}`;
    client.textContent = session.client;
    const signedIn = timeLine(root, `signed-in-${session.id}`, "Signed in", session.signed_in_at);
    const used = timeLine(root, `last-used-${session.id}`, "Last used", session.last_used_at);
    const facts = root.createElement("div");
    facts.append(client, signedIn, used);
    row.append(facts);
    if (canRevoke(session)) {
      const button = root.createElement("button");
      button.type = "button";
      button.id = `revoke-${session.id}`;
      button.textContent = "Revoke";
      button.setAttribute("aria-labelledby", `${button.id} ${client.id} ${signedIn.id}`);
      button.addEventListener("click", () => revoke(session.id));
      row.append(button);
    } else {
      const own = root.createElement("span");
      own.textContent = "This browser";
      row.append(own);
    }
    return row;
  }

  return {
    onRevoke(handler: (sessionId: string) => void) {
      revoke = handler;
    },
    showSessions(shown?: SessionPanel) {
      panel.hidden = shown === undefined;
      none.hidden = shown?.sessions.length !== 0;
      list.replaceChildren(...(shown?.sessions ?? []).map(item));
    },
  };
}
