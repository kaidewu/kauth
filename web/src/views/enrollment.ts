import type { EnrollmentStatus } from "../enrollment-flow";

export const STATUS_MESSAGES: Record<EnrollmentStatus, string> = {
  unsupported: "This page needs a current browser with passkey support.",
  working: "Working. Follow your browser's passkey prompt.",
  cancelled:
    "The passkey prompt was cancelled or timed out. Your code is still valid. Try again.",
  rejected:
    "Enrollment was not accepted. The code may be wrong, expired or already used. Check the username and code, or request a new code.",
  unavailable: "The service is unavailable. Try again in a moment.",
  unknown_outcome:
    "No answer was received, so it is unknown whether your passkey was registered. Try again. If the code is not accepted, request a new code.",
  failed: "The passkey could not be registered. Try again.",
  registered: "Your passkey is registered. You are not signed in.",
};

export function createEnrollmentView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const form = element<HTMLFormElement>("enrollment");
  const fields = element<HTMLFieldSetElement>("fields");
  const username = element<HTMLInputElement>("username");
  const code = element<HTMLInputElement>("code");
  const status = element<HTMLParagraphElement>("status");

  return {
    ready() {
      fields.disabled = false;
    },
    onSubmit(handler: (username: string, code: string) => void) {
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(username.value, code.value);
      });
    },
    show(next: EnrollmentStatus) {
      fields.disabled = ["working", "unsupported", "registered"].includes(next);
      status.textContent = STATUS_MESSAGES[next];
      status.dataset.state = next;
      if (next !== "working") status.focus();
    },
    clearCode() {
      code.value = "";
    },
  };
}
