/** Seconds are shown because the times are what tells two rows apart. */
export function localTime(value: string): { machine: string; text: string } {
  const date = new Date(value);
  return {
    machine: date.toISOString(),
    text: date.toLocaleString("en", { dateStyle: "medium", timeStyle: "medium" }),
  };
}

export function timeLine(root: Document, id: string, label: string, value: string) {
  const line = root.createElement("span");
  line.id = id;
  const time = root.createElement("time");
  const { machine, text } = localTime(value);
  time.dateTime = machine;
  time.textContent = text;
  line.append(`${label} `, time);
  return line;
}
