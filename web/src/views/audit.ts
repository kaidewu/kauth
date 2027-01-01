import type { AuditFilters, AuditState, SubjectLists } from "../audit-flow";
import type {
  AuditEventResponse,
  AuditOperation,
  AuditSubject,
  AuditSubjectKind,
} from "../types/audit";
import { AUDIT_LABELS } from "./audit-labels";
import { localTime } from "./time";
import { createTraceView, traceCount } from "./trace";

export const AUDIT_MESSAGES: Record<Exclude<AuditState["name"], "older_added">, string> = {
  loading: "Reading the events.",
  ready: "",
  empty: "No events.",
  no_match: "No events match these filters. Choose others to see more.",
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
  const group = event.group_name ?? event.group_id;
  const application = event.application_name ?? event.application_id;
  const theme = event.theme_name ?? event.theme_id;
  const targets: [string, string | null][] = [
    ["User", event.target_username ?? event.target_account_id],
    ["Group", event.group_deleted ? `${group} (deleted)` : group],
    ["Application", event.application_deleted ? `${application} (deleted)` : application],
    ["Theme", event.theme_deleted ? `${theme} (deleted)` : theme],
    ["Passkey", event.passkey_id],
    ["Session", event.session_id],
  ];
  return [
    `By: ${actor(event)}`,
    ...targets.flatMap(([label, value]) => (value === null ? [] : [`${label}: ${value}`])),
  ];
}

/** Says which lists are missing from the subject filter; empty when all were read. */
export function subjectNote({ people, groups, applications }: SubjectLists): string {
  const missing = Object.entries({ people, groups, applications })
    .filter(([, list]) => list === undefined)
    .map(([name]) => name);
  if (missing.length === 0) return "";
  const named = new Intl.ListFormat("en-GB").format(missing);
  return `The ${named} could not be read. Reload the page to filter by them.`;
}

/** Reads an option value of the subject filter, such as `group:<id>`. */
export function parseSubject(value: string): AuditSubject | undefined {
  const [, kind, id] = /^(account|group|application):(.+)$/.exec(value) ?? [];
  return kind && id ? { kind: kind as AuditSubjectKind, id } : undefined;
}

export function createAuditView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const status = element<HTMLParagraphElement>("status");
  const operation = element<HTMLSelectElement>("operation");
  const subject = element<HTMLSelectElement>("subject");
  const note = element<HTMLParagraphElement>("subject-note");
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
    showSubjects(lists?: SubjectLists) {
      const kinds: [string, string, AuditSubjectKind, [string, string][]][] = [
        ["People", "person", "account", lists?.people?.map((p) => [p.id, p.username]) ?? []],
        ["Groups", "group", "group", lists?.groups?.map((g) => [g.id, g.name]) ?? []],
        [
          "Applications",
          "application",
          "application",
          lists?.applications?.map((a) => [a.client_id, a.name]) ?? [],
        ],
      ];
      const drawn = kinds.flatMap(([label, word, kind, entries]) => {
        if (entries.length === 0) return [];
        const group = root.createElement("optgroup");
        group.label = label;
        group.append(
          ...entries.map(([id, name]) => {
            const choice = root.createElement("option");
            choice.value = `${kind}:${id}`;
            // A closed select does not show the group, and two kinds may share a name.
            choice.textContent = `${name} (${word})`;
            return choice;
          }),
        );
        return [group];
      });
      // The first option, "All", is in the page.
      subject.replaceChildren(subject.options[0]!, ...drawn);
      subject.value = "";
      subject.disabled = drawn.length === 0;
      note.textContent = lists ? subjectNote(lists) : "";
    },
    onFilter(handler: (chosen: AuditFilters) => void) {
      for (const [value, label] of Object.entries(AUDIT_LABELS)) {
        const choice = root.createElement("option");
        choice.value = value;
        choice.textContent = label;
        operation.append(choice);
      }
      const changed = () =>
        handler({
          operation: (operation.value || undefined) as AuditOperation | undefined,
          subject: parseSubject(subject.value),
        });
      operation.addEventListener("change", changed);
      subject.addEventListener("change", changed);
      operation.disabled = false;
    },
    onOlder(handler: () => void) {
      older.addEventListener("click", handler);
    },
    show(state: AuditState) {
      status.textContent = statusText(state);
      // The new list is announced too; on screen the strip already says how many.
      if (state.name === "ready") status.append(span(traceCount(shown), "quiet"));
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
