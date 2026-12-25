import type { AuditState } from "../audit-flow";
import type { AuditEventResponse, AuditOperation } from "../types/audit";
import { AUDIT_LABELS } from "./audit-labels";
import { localTime } from "./time";
import { createTraceView } from "./trace";

export const AUDIT_MESSAGES: Record<Exclude<AuditState["name"], "older_added">, string> = {
  loading: "Reading the events.",
  ready: "",
  empty: "No events.",
  list_failed: "The events could not be read. Reload the page to try again.",
  loading_older: "Reading older events.",
  older_failed: "The older events could not be read. Try again.",
};

export function statusText({ name, added = 0 }: AuditState): string {
  if (name !== "older_added") return AUDIT_MESSAGES[name];
  return `${added} older ${added === 1 ? "event" : "events"} added.`;
}

export function outcomeText({ outcome, reason }: AuditEventResponse): string {
  const word = outcome === "success" ? "Success" : "Denied";
  return reason === null ? word : `${word} (${reason})`;
}

function actor({ actor_kind, actor_username, actor_id }: AuditEventResponse): string {
  if (actor_kind === "operator") return "Operator";
  if (actor_kind === "unauthenticated") return "Not signed in";
  return actor_username ?? actor_id ?? "Unknown account";
}

/** Who acted, then one line for each target the event has. */
export function partyLines(event: AuditEventResponse): string[] {
  const targets: [string, string | null][] = [
    ["User", event.target_username ?? event.target_account_id],
    ["Group", event.group_name ?? event.group_id],
    ["Application", event.application_name ?? event.application_id],
    ["Passkey", event.passkey_id],
    ["Session", event.session_id],
  ];
  return [
    `By: ${actor(event)}`,
    ...targets.flatMap(([label, value]) => (value === null ? [] : [`${label}: ${value}`])),
  ];
}

export function createAuditView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const status = element<HTMLParagraphElement>("status");
  const operation = element<HTMLSelectElement>("operation");
  const list = element<HTMLOListElement>("events");
  const older = element<HTMLButtonElement>("older");
  const trace = createTraceView(root);
  let shown: AuditEventResponse[] = [];

  function span(content: string, className = "") {
    const node = root.createElement("span");
    node.className = className;
    node.textContent = content;
    return node;
  }

  function item(event: AuditEventResponse) {
    const row = root.createElement("li");
    const time = root.createElement("time");
    const { machine, text } = localTime(event.occurred_at);
    time.dateTime = machine;
    time.textContent = text;
    const title = root.createElement("strong");
    title.append(
      span(AUDIT_LABELS[event.operation]),
      span(": ", "quiet"),
      span(outcomeText(event), event.outcome),
    );
    const parties = root.createElement("div");
    parties.className = "parties";
    parties.append(...partyLines(event).map((line) => span(line)));
    row.append(time, title, parties);
    return row;
  }

  return {
    onFilter(handler: (chosen?: AuditOperation) => void) {
      for (const [value, label] of Object.entries(AUDIT_LABELS)) {
        const choice = root.createElement("option");
        choice.value = value;
        choice.textContent = label;
        operation.append(choice);
      }
      operation.addEventListener("change", () =>
        handler((operation.value || undefined) as AuditOperation | undefined),
      );
      operation.disabled = false;
    },
    onOlder(handler: () => void) {
      older.addEventListener("click", handler);
    },
    show(state: AuditState) {
      status.textContent = statusText(state);
      status.dataset.state = state.name;
    },
    showEvents(events: AuditEventResponse[]) {
      list.replaceChildren(...events.map(item));
      shown = events;
      trace.show(shown);
    },
    addEvents(events: AuditEventResponse[]) {
      list.append(...events.map(item));
      shown = [...shown, ...events];
      trace.show(shown);
    },
    showOlder(more: boolean) {
      // A hidden button cannot keep the focus.
      const hadFocus = !more && root.activeElement === older;
      older.hidden = !more;
      if (hadFocus) status.focus();
    },
  };
}
