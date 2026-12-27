import { describe, expect, it, vi } from "vitest";
import { createDeleteDialog, nameMatches } from "../src/views/delete-dialog";

describe("nameMatches", () => {
  it("accepts the exact name", () => {
    expect(nameMatches("test-readers", "test-readers")).toBe(true);
  });

  it.each([
    "Test-Readers",
    "TEST-READERS",
    " test-readers",
    "test-readers ",
    "test-reader",
    "test-readerss",
    "",
  ])("rejects %j", (typed) => {
    expect(nameMatches(typed, "test-readers")).toBe(false);
  });
});

/** Just enough of the elements the dialog touches. */
function setup() {
  const element = () => {
    const listeners: Record<string, (event: unknown) => void> = {};
    return {
      listeners,
      textContent: "",
      value: "",
      disabled: false,
      addEventListener: (type: string, listener: (event: unknown) => void) =>
        (listeners[type] = listener),
      showModal: vi.fn(),
      close: vi.fn(),
      focus: vi.fn(),
    };
  };
  const elements = new Map<string, ReturnType<typeof element>>();
  const at = (id: string) => {
    const found = elements.get(id) ?? element();
    elements.set(id, found);
    return found;
  };
  const dialog = createDeleteDialog({ getElementById: at } as unknown as Document);
  const confirmed = vi.fn();
  dialog.onConfirm(confirmed);
  const type = (value: string) => {
    at("delete-typed").value = value;
    at("delete-typed").listeners.input?.({});
  };
  const submit = () => at("delete-form").listeners.submit?.({ preventDefault: vi.fn() });
  return { dialog, at, type, submit, confirmed };
}

describe("delete dialog", () => {
  const subject = { name: "test-readers", note: "A note." };

  it("opens cleared, disabled and focused on the field, every time", () => {
    const page = setup();
    page.dialog.open(subject);
    page.type("test-readers");
    expect(page.at("delete-submit").disabled).toBe(false);
    page.dialog.open(subject);
    expect(page.at("delete-typed").value).toBe("");
    expect(page.at("delete-submit").disabled).toBe(true);
    expect(page.at("delete-typed").focus).toHaveBeenCalledTimes(2);
    expect(page.at("delete-expected").textContent).toBe("test-readers");
    expect(page.at("delete-note").textContent).toBe("A note.");
  });

  it("confirms only the exact name, closing first", () => {
    const page = setup();
    page.dialog.open(subject);
    page.type("Test-Readers");
    expect(page.at("delete-submit").disabled).toBe(true);
    page.submit();
    expect(page.confirmed).not.toHaveBeenCalled();
    page.type("test-readers");
    page.submit();
    expect(page.at("delete-dialog").close).toHaveBeenCalledBefore(page.confirmed);
    expect(page.confirmed).toHaveBeenCalledOnce();
  });
});
