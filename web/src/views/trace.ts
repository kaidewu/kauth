import type { AuditEventResponse } from "../types/audit";
import { localTime } from "./time";

/** Where each event falls between the first and the last one, in percent of the strip. */
export function tracePositions(times: number[]): number[] {
  const first = Math.min(...times);
  const span = Math.max(...times) - first || 1;
  return times.map((time) => 4 + (92 * (time - first)) / span);
}

export function traceCount(events: AuditEventResponse[]): string {
  const denied = events.filter((event) => event.outcome === "denied").length;
  return `${events.length} ${events.length === 1 ? "event" : "events"} shown, ${denied} denied.`;
}

export function createTraceView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const section = element("timeline");
  const strip = element("trace");

  function end(id: string, event: AuditEventResponse) {
    const { machine, text } = localTime(event.occurred_at);
    const time = element<HTMLTimeElement>(id);
    time.dateTime = machine;
    time.textContent = text;
  }

  return {
    /** Newest first, as the list. */
    show(events: AuditEventResponse[]) {
      section.hidden = events.length === 0;
      const positions = tracePositions(events.map((event) => Date.parse(event.occurred_at)));
      strip.replaceChildren(
        ...events.map((event, i) => {
          const mark = root.createElement("i");
          mark.className = event.outcome;
          mark.style.setProperty("--x", `${positions[i]}%`);
          return mark;
        }),
      );
      element("trace-count").textContent = traceCount(events);
      if (events.length === 0) return;
      end("trace-from", events[events.length - 1]!);
      end("trace-to", events[0]!);
    },
  };
}
