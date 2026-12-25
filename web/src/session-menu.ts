import type { SessionApi } from "./api/session";

const UNCONFIRMED = "Sign-out is not confirmed. Your session may still be active. Try again.";

/** The own name and the sign-out button, on the pages whose flow reads no session. */
export async function mountSessionMenu(
  root: Document,
  api: Pick<SessionApi, "read" | "end">,
  navigate: (path: "/") => void,
): Promise<void> {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const signOut = element<HTMLButtonElement>("sign-out");
  const status = element("status");

  signOut.addEventListener("click", async () => {
    // Leaving while an answer is on its way could lose a secret that is shown only once.
    if (root.querySelector("#actions:disabled")) return;
    signOut.disabled = true;
    const ended = await api.end();
    if (ended.ok) return navigate("/");
    signOut.disabled = false;
    status.textContent = UNCONFIRMED;
    status.dataset.state = "failed";
    status.focus();
  });
  signOut.disabled = false;

  const read = await api.read();
  if (!read.ok) return;
  element("signed-in-user").textContent = read.value.username;
  element("identity").hidden = false;
}
