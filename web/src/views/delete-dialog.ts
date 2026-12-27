export function nameMatches(typed: string, name: string): boolean {
  return typed === name;
}

export interface DeleteDialog {
  open(subject: { name: string; note: string }): void;
  close(): void;
  onConfirm(handler: () => void): void;
}

export function createDeleteDialog(root: Document): DeleteDialog {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const dialog = element<HTMLDialogElement>("delete-dialog");
  const title = element("delete-name");
  const note = element("delete-note");
  const expected = element("delete-expected");
  const typed = element<HTMLInputElement>("delete-typed");
  const submit = element<HTMLButtonElement>("delete-submit");
  let name = "";
  let confirm: () => void = () => {};

  typed.addEventListener("input", () => {
    submit.disabled = !nameMatches(typed.value, name);
  });
  element("delete-cancel").addEventListener("click", () => dialog.close());
  element("delete-form").addEventListener("submit", (event) => {
    event.preventDefault();
    if (!nameMatches(typed.value, name)) return;
    // The message is behind an open dialog, where it could not take the focus.
    dialog.close();
    confirm();
  });

  return {
    open(subject) {
      name = subject.name;
      title.textContent = name;
      expected.textContent = name;
      note.textContent = subject.note;
      typed.value = "";
      // Clearing by code fires no input event.
      submit.disabled = true;
      dialog.showModal();
      typed.focus();
    },
    close: () => dialog.close(),
    onConfirm(handler) {
      confirm = handler;
    },
  };
}
