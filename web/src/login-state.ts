export type LoginState = "form" | "working" | "cancelled" | "failed";

export function loginState(status = ""): LoginState {
  if (["", "checking", "form"].includes(status)) return "form";
  if (["working", "completed", "signed_in"].includes(status)) return "working";
  return status === "cancelled" ? "cancelled" : "failed";
}

function follow(page: HTMLElement, status: HTMLElement) {
  const paint = () => {
    page.dataset.state = loginState(status.dataset.state);
  };
  new MutationObserver(paint).observe(status, { attributeFilter: ["data-state"] });
  paint();
}

if (typeof document !== "undefined") {
  const page = document.querySelector<HTMLElement>(".page");
  const status = document.getElementById("status");
  if (page && status) follow(page, status);
}
