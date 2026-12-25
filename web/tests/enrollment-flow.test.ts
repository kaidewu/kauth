import { describe, expect, it, vi } from "vitest";
import { createEnrollmentApi } from "../src/api/enrollment";
import { createEnrollmentFlow, isSupported } from "../src/enrollment-flow";

const options = () => Response.json({ ceremony_id: "ceremony", options: { publicKey: {} } });
const registered = () => new Response(null, { status: 204 });
const refused = (status: number, error: string) => Response.json({ error }, { status });

function setup(...replies: (Response | Error)[]) {
  const fetcher = vi.fn<typeof fetch>(async () => {
    const reply = replies.shift() ?? new Error("unexpected request");
    if (reply instanceof Error) throw reply;
    return reply;
  });
  const createCredential = vi.fn(async () => ({ id: "credential" }) as RegistrationResponseJSON);
  const view = { show: vi.fn(), clearCode: vi.fn() };
  const enroll = createEnrollmentFlow({
    api: createEnrollmentApi(fetcher),
    createCredential,
    view,
  });
  const submit = () => enroll("test-admin", "0000-0000-0000-0000");
  const shown = () => view.show.mock.lastCall?.[0];
  return { fetcher, createCredential, view, submit, shown };
}

describe("enrollment flow", () => {
  it("registers once, then clears the code and ignores further submits", async () => {
    const flow = setup(options(), registered());
    await flow.submit();
    await flow.submit();

    expect(flow.view.show.mock.calls).toEqual([["working"], ["registered"]]);
    expect(flow.view.clearCode).toHaveBeenCalledOnce();
    expect(flow.fetcher).toHaveBeenCalledTimes(2);
  });

  it("ignores a submit while one is pending", async () => {
    const flow = setup(options(), registered());
    await Promise.all([flow.submit(), flow.submit()]);
    expect(flow.fetcher).toHaveBeenCalledTimes(2);
  });

  it.each(["NotAllowedError", "AbortError"])("keeps the code after %s and retries", async (name) => {
    const flow = setup(options(), options(), registered());
    flow.createCredential.mockRejectedValueOnce(new DOMException("", name));

    await flow.submit();
    expect(flow.shown()).toBe("cancelled");
    expect(flow.view.clearCode).not.toHaveBeenCalled();
    expect(flow.fetcher).toHaveBeenCalledOnce();

    await flow.submit();
    expect(flow.shown()).toBe("registered");
  });

  it("reports other authenticator errors without sending anything", async () => {
    const flow = setup(options());
    flow.createCredential.mockRejectedValueOnce(new DOMException("", "SecurityError"));
    await flow.submit();
    expect(flow.shown()).toBe("failed");
    expect(flow.fetcher).toHaveBeenCalledOnce();
  });

  it.each([
    ["rejected", refused(403, "enrollment_rejected")],
    ["unavailable", refused(503, "unavailable")],
    ["unavailable", new TypeError()],
    ["failed", refused(500, "internal")],
  ])("shows %s when the options request fails", async (status, reply) => {
    const flow = setup(reply);
    await flow.submit();
    expect(flow.shown()).toBe(status);
    expect(flow.createCredential).not.toHaveBeenCalled();
  });

  it.each([
    ["rejected", refused(403, "enrollment_rejected")],
    ["unavailable", refused(503, "unavailable")],
    ["unknown_outcome", new TypeError()],
    ["unknown_outcome", new Response("", { status: 504 })],
  ])("restarts from options after %s at finish", async (status, reply) => {
    const flow = setup(options(), reply, options(), registered());
    await flow.submit();
    expect(flow.shown()).toBe(status);
    expect(flow.view.clearCode).not.toHaveBeenCalled();

    await flow.submit();
    expect(flow.fetcher.mock.calls[2][0]).toBe("/api/v1/enrollment/options");
    expect(flow.createCredential).toHaveBeenCalledTimes(2);
  });
});

describe("browser support", () => {
  const complete = {
    PublicKeyCredential: {
      parseCreationOptionsFromJSON: () => {},
      prototype: { toJSON: () => {} },
    },
    navigator: { credentials: { create: () => {} } },
  };

  it("accepts a browser with the native JSON helpers", () => {
    expect(isSupported(complete)).toBe(true);
  });

  it.each([
    ["PublicKeyCredential", { ...complete, PublicKeyCredential: undefined }],
    ["the parser", { ...complete, PublicKeyCredential: { prototype: { toJSON: 1 } } }],
    [
      "toJSON",
      { ...complete, PublicKeyCredential: { parseCreationOptionsFromJSON: () => {} } },
    ],
    ["navigator.credentials", { ...complete, navigator: {} }],
  ])("rejects a browser without %s", (_name, scope) => {
    expect(isSupported(scope)).toBe(false);
  });
});
