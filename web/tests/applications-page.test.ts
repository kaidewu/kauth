import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import {
  APPLICATION_MESSAGES,
  createApplicationsView,
  DELETE_NOTE,
  statusText,
} from "../src/views/applications";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../applications.html");
const sources = [
  "../src/applications.ts",
  "../src/applications-flow.ts",
  "../src/views/applications.ts",
  "../src/api/applications.ts",
  "../src/views/delete-dialog.ts",
].map(read);

describe("applications page", () => {
  it("has the language, landmark, heading and one live region", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Applications<\/h1>[\s\S]*<\/main>/);
    expect(html).toContain('<p id="status" role="status" tabindex="-1"></p>');
    expect(html.match(/role="status"/g)).toHaveLength(1);
  });

  it("starts with the result and the management hidden and the form disabled", () => {
    expect(html).toMatch(/<section id="registration"[^>]* hidden>/);
    expect(html).toContain('<div id="management" hidden>');
    expect(html).toContain('<fieldset id="actions" disabled>');
    // The panel is drawn again after every change; the secret must not be inside it.
    const [secret, panel] = [html.indexOf('id="registration"'), html.indexOf('id="group-panel"')];
    expect(secret).toBeLessThan(panel);
    expect(html.slice(secret, panel)).toContain("</section>");
  });

  it("labels its controls and warns about the secret", () => {
    expect(html).toContain('<label for="new-application">');
    expect(html).toContain('<label for="new-callbacks">');
    expect(html).toContain("Shown once.");
    expect(html).toContain("Registration alone gives nobody access.");
  });

  it("has a hidden group panel inside the fieldset, after the list", () => {
    expect(html).toMatch(/<section id="group-panel"[^>]* aria-labelledby="allowed-title" hidden>/);
    expect(html).toContain('<h2 id="allowed-title" class="big" tabindex="-1">');
    expect(html).toContain('<label for="new-allowed">Group</label>');
    expect(html.indexOf('<ul id="applications" class="list">')).toBeLessThan(html.indexOf('id="group-panel"'));
    expect(html.indexOf('id="group-panel"')).toBeLessThan(html.indexOf("</fieldset>"));
    const flat = html.replace(/\s+/g, " ");
    expect(flat).toContain("Allowed groups of");
    expect(flat).toContain("No allowed groups. Nobody can enter this application.");
    expect(flat).toContain(
      "Only active members of an allowed group can enter. Kauth administrators get no exception.",
    );
    expect(flat).toContain("No other group to allow. Create groups on the groups page.");
  });

  it("shows the panel messages", () => {
    expect(APPLICATION_MESSAGES).toMatchObject({
      groups_failed: "The allowed groups could not be read. Try again.",
      group_allowed: "Group allowed.",
      group_removed: "Group removed.",
      not_found: "That application or group was not found.",
      signed_out:
        "You are no longer signed in as an administrator. Store the client secret, then reload the page.",
    });
  });

  it("links to the console's pages and has nothing inline or absolute", () => {
    expect(html.match(/<a [^>]*>/g)).toEqual([
      '<a href="/console">',
      '<a href="/applications" aria-current="page">',
      '<a href="/groups">',
      '<a href="/audit">',
      '<a href="/themes">',
      '<a class="link" href="/passkeys">',
    ]);
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toContain("<style");
    expect(html).not.toMatch(/\sstyle=/);
    expect(html).not.toMatch(/https?:\/\//);
  });

  it("clears the secret on pagehide", () => {
    expect(sources[0]).toContain('addEventListener("pagehide", () => flow.hidden())');
  });

  it.each([/localStorage/, /sessionStorage/, /document\.title/, /innerHTML/, /history\./, /\bconsole\.(log|error|warn|info|debug)/])(
    "never touches %s",
    (needle) => {
      for (const source of sources) expect(source).not.toMatch(needle);
    },
  );

  it("edits and renews through native dialogs outside the fieldset", () => {
    const flat = html.replace(/\s+/g, " ");
    const after = html.slice(html.indexOf("</fieldset>"));
    expect(after).toContain('<dialog id="edit-dialog" aria-labelledby="edit-title">');
    expect(after).toContain(
      '<dialog id="renew-dialog" aria-labelledby="renew-title" aria-describedby="renew-note">',
    );
    expect(flat).toContain('aria-labelledby="edit-open allowed-application"> Edit </button>');
    expect(flat).toContain('aria-labelledby="renew-open secret-term allowed-application"');
    expect(flat).toContain('<dt id="secret-term">Client secret</dt>');
    expect(flat).toContain("Kept only as a hash.");
    expect(flat).toContain("The client ID stays the same.");
    expect(flat).toContain('<label for="edit-new-name">New name</label>');
    expect(flat).toContain('<label for="edit-callbacks">New callbacks</label>');
    expect(flat).toContain('aria-describedby="edit-callback-rules edit-callback-note"');
    expect(flat).toContain(
      "Removing one stops new sign-ins through it. One in progress can still finish for up to 60 seconds.",
    );
    expect(flat).toContain('<button id="renew-cancel" type="button" autofocus>Cancel</button>');
    expect(flat).toContain('<button class="primary" type="submit">Renew secret</button>');
    expect(flat).toContain(
      "The current secret stops working at once. The application fails until it has the new one, which is shown once.",
    );
  });

  it("offers Delete on the record, confirmed by typing the name", () => {
    const flat = html.replace(/\s+/g, " ");
    expect(flat).toContain(
      '<button id="delete-open" class="danger" type="button" aria-labelledby="delete-open allowed-application" > Delete </button>',
    );
    expect(html.indexOf('id="edit-open"')).toBeLessThan(html.indexOf('id="delete-open"'));
    const after = html.slice(html.indexOf("</fieldset>"));
    expect(after).toContain(
      '<dialog id="delete-dialog" aria-labelledby="delete-title" aria-describedby="delete-note">',
    );
    expect(after).toContain('<label for="delete-typed">Type <strong id="delete-expected">');
    expect(after).toContain('<button id="delete-cancel" type="button">');
    expect(after).toContain(
      '<button id="delete-submit" class="danger" type="submit" disabled>Delete application</button>',
    );
    expect(html).not.toMatch(/id="delete-typed"[^>]*placeholder/);
    expect(APPLICATION_MESSAGES.deleted).toBe("Application deleted.");
    expect(DELETE_NOTE).toBe(
      "Its allowed groups, codes and refresh tokens are deleted with it; the groups themselves stay. The application's own session stays open until the application ends it, and tokens already issued work for up to 5 minutes. This cannot be undone.",
    );
  });

  it("shows the edit and renewal messages", () => {
    expect(APPLICATION_MESSAGES).toMatchObject({
      edited: "Application saved.",
      secret_renewed: "Client secret renewed. The new one is below.",
      secret_unknown:
        "The outcome is unknown. The old client secret may no longer work. Renew it again.",
    });
  });

  it("shows the arch messages and adds the stale note", () => {
    expect(APPLICATION_MESSAGES.registered).toBe(
      "Application registered. The client secret is below.",
    );
    expect(APPLICATION_MESSAGES.outcome_unknown).toBe(
      "The outcome is unknown. If the application is in the list, its secret is lost: open it and renew the client secret.",
    );
    expect(statusText({ name: "registered" })).toBe(APPLICATION_MESSAGES.registered);
    expect(statusText({ name: "registered", stale: true })).toContain("may be out of date");
  });
});

/** Just enough of the elements the two dialogs touch. */
function dialogs() {
  const element = () => {
    const listeners: Record<string, (event: unknown) => void> = {};
    return {
      listeners,
      value: "",
      defaultValue: "",
      textContent: "",
      hidden: false,
      addEventListener: (type: string, listener: (event: unknown) => void) =>
        (listeners[type] = listener),
      replaceChildren: vi.fn(),
      querySelectorAll: () => [],
      disabled: false,
      focus: vi.fn(),
      showModal: vi.fn(),
      close: vi.fn(),
      reset: vi.fn(),
    };
  };
  const elements = new Map<string, ReturnType<typeof element>>();
  const at = (id: string) => {
    const found = elements.get(id) ?? element();
    elements.set(id, found);
    return found;
  };
  const root = { getElementById: at, createElement: element };
  const view = createApplicationsView(root as unknown as Document, "https://kauth.test");
  const fire = (id: string, type: string) =>
    at(id).listeners[type]?.({ preventDefault: vi.fn() });
  return { view, at, fire };
}

describe("edit and renew dialogs", () => {
  const application = {
    client_id: "a1",
    name: "wiki",
    callbacks: ["a", "b"],
    sign_out_addresses: [],
  };
  const shown = { application, allowed: [], candidates: [] };

  it("lists the sign-out addresses, or says there are none", () => {
    const page = dialogs();
    const listed = () =>
      page.at("sign-out-addresses").replaceChildren.mock.lastCall?.map((item) => item.textContent);
    page.view.showGroups(shown);
    expect(listed()).toEqual(["None."]);
    const sign_out_addresses = ["https://a.test", "https://a.test/"];
    page.view.showGroups({ ...shown, application: { ...application, sign_out_addresses } });
    expect(listed()).toEqual(sign_out_addresses);
    expect(page.at("edit-sign-out-addresses").defaultValue).toBe(sign_out_addresses.join("\n"));
    page.view.showGroups();
    expect(listed()).toEqual([]);
    expect(page.at("edit-sign-out-addresses").defaultValue).toBe("");
  });

  it("asks for sign-out addresses in both forms, optional at registration", () => {
    const flat = html.replace(/\s+/g, " ");
    expect(flat).toContain(
      '<label for="new-sign-out-addresses">Sign-out addresses (optional)</label>',
    );
    expect(flat).toContain(
      '<label for="edit-sign-out-addresses">New addresses after sign-out</label>',
    );
    expect(flat).toContain("<dt>Sign-out addresses</dt>");
    expect(html).not.toMatch(/<textarea[^>]*sign-out-addresses[^>]*required/);
    expect(APPLICATION_MESSAGES.invalid_request).toBe(
      "That request was not accepted. Check the name and address rules.",
    );
  });

  it("fills the saved values as defaults and closes both with the panel", () => {
    const page = dialogs();
    page.view.showGroups(shown);
    expect(page.at("edit-new-name").defaultValue).toBe("wiki");
    expect(page.at("edit-callbacks").defaultValue).toBe("a\nb");
    expect(page.at("edit-name").textContent).toBe("wiki");
    expect(page.at("renew-name").textContent).toBe("wiki");
    expect(page.at("edit-dialog").close).not.toHaveBeenCalled();
    page.view.showGroups();
    expect(page.at("edit-dialog").close).toHaveBeenCalledOnce();
    expect(page.at("renew-dialog").close).toHaveBeenCalledOnce();
    expect(page.at("edit-new-name").defaultValue).toBe("");
  });

  it("keeps the typed text on submit, and drops it on Cancel and Escape", () => {
    const page = dialogs();
    const save = vi.fn();
    page.view.onEdit(save);
    page.at("edit-new-name").value = "typed";
    page.at("edit-callbacks").value = "c";
    page.at("edit-sign-out-addresses").value = "s";
    page.fire("edit-application", "submit");
    expect(page.at("edit-dialog").close).toHaveBeenCalledBefore(save);
    expect(save).toHaveBeenCalledExactlyOnceWith("typed", "c", "s");
    expect(page.at("edit-application").reset).not.toHaveBeenCalled();
    page.fire("edit-cancel", "click");
    page.fire("edit-dialog", "cancel");
    expect(page.at("edit-application").reset).toHaveBeenCalledTimes(2);
  });

  it("asks for the opened name, sends only an exact match and closes with the panel", () => {
    const page = dialogs();
    const remove = vi.fn();
    page.view.onDelete(remove);
    page.view.showGroups(shown);
    page.fire("delete-open", "click");
    expect(page.at("delete-name").textContent).toBe("wiki");
    expect(page.at("delete-note").textContent).toBe(DELETE_NOTE);
    expect(page.at("delete-submit").disabled).toBe(true);
    page.at("delete-typed").value = "Wiki";
    page.fire("delete-form", "submit");
    expect(remove).not.toHaveBeenCalled();
    page.at("delete-typed").value = "wiki";
    page.fire("delete-form", "submit");
    expect(remove).toHaveBeenCalledOnce();
    expect(page.at("delete-dialog").close).toHaveBeenCalledBefore(remove);
    page.view.showGroups();
    expect(page.at("delete-dialog").close).toHaveBeenCalledTimes(2);
  });

  it("renews only on submit, closing first", () => {
    const page = dialogs();
    const renew = vi.fn();
    page.view.onRenew(renew);
    page.fire("renew-open", "click");
    page.fire("renew-cancel", "click");
    expect(renew).not.toHaveBeenCalled();
    page.fire("renew-form", "submit");
    expect(page.at("renew-dialog").close).toHaveBeenCalledBefore(renew);
    expect(renew).toHaveBeenCalledOnce();
  });
});
