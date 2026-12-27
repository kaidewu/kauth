import { createServer } from "node:https";
import * as client from "openid-client";
import { listenLocally, makeCertificate } from "./https-proxy";

// Another registrable domain than Kauth's, so that Chrome applies SameSite to every visit.
export const CLIENT_HOST = "client-one.test";
export const CLIENT_ORIGIN = `https://${CLIENT_HOST}`;
export const CALLBACK = `${CLIENT_ORIGIN}/callback`;

export interface Attempt {
  state: string;
  nonce: string;
  verifier: string;
}

async function authorizationUrl(
  config: client.Configuration,
  flaw: string | null,
  { state, nonce, verifier }: Attempt,
  scope: string,
) {
  const url = client.buildAuthorizationUrl(config, {
    redirect_uri: flaw === "callback" ? `${CLIENT_ORIGIN}/other` : CALLBACK,
    scope,
    state,
    nonce,
    code_challenge: await client.calculatePKCECodeChallenge(verifier),
    code_challenge_method: "S256",
  });
  if (flaw === "pkce") {
    url.searchParams.delete("code_challenge");
    url.searchParams.delete("code_challenge_method");
  }
  return url.href;
}

const page = (body: string) => `<!doctype html><html lang="en"><title>Client</title>${body}</html>`;
const HOME = page(
  `<a href="/login">Sign in</a>` +
    ` <a href="/login?flaw=callback">Sign in with a wrong callback</a>` +
    ` <a href="/login?flaw=pkce">Sign in without PKCE</a>`,
);

const attribute = (value: string) => value.replaceAll("&", "&amp;").replaceAll('"', "&quot;");

/** The same request to Kauth as a link and as a form. */
function leavePage(endSession: URL) {
  const fields = [...endSession.searchParams]
    .map(([name, value]) => `<input type="hidden" name="${name}" value="${attribute(value)}">`)
    .join("");
  return page(
    `<a href="${attribute(endSession.href)}">Sign out by link</a>` +
      `<form method="post" action="${endSession.origin}${endSession.pathname}">${fields}` +
      `<button>Sign out by form</button></form>`,
  );
}

/** A token request as the client's server makes it, straight to the service. */
export async function tokenRequest(
  port: string,
  clientId: string,
  secret: string,
  parameters: Record<string, string>,
) {
  const response = await fetch(`http://127.0.0.1:${port}/oidc/token`, {
    method: "POST",
    headers: { authorization: `Basic ${Buffer.from(`${clientId}:${secret}`).toString("base64")}` },
    body: new URLSearchParams(parameters),
  });
  const body = (await response.json()) as Partial<
    Record<"id_token" | "refresh_token" | "error", string>
  >;
  return { status: response.status, ...body };
}

/** A client application: a page with links, `/login`, the callback and the way out. */
export async function startClientSite(dir: string) {
  const { key, cert, spki } = makeCertificate(dir, CLIENT_HOST);
  const attempts: Attempt[] = [];
  const callbacks: URLSearchParams[] = [];
  /** Every other path that was asked for. */
  const others: string[] = [];
  let config: client.Configuration | undefined;
  let scope = "openid";
  let endSession: URL | undefined;

  const server = createServer({ key, cert }, async (request, response) => {
    const url = new URL(request.url!, CLIENT_ORIGIN);
    const html = (body: string) =>
      response.writeHead(200, { "content-type": "text/html" }).end(body);
    const redirect = (location: string) => response.writeHead(303, { location }).end();
    if (url.pathname === "/") return html(HOME);
    if (url.pathname === "/done") return html(page("<h1>Back at the client</h1>"));
    if (url.pathname === "/favicon.ico") return response.writeHead(404).end();
    if (url.pathname === "/login") {
      const attempt = {
        state: client.randomState(),
        nonce: client.randomNonce(),
        verifier: client.randomPKCECodeVerifier(),
      };
      attempts.push(attempt);
      const flaw = url.searchParams.get("flaw");
      return redirect(await authorizationUrl(config!, flaw, attempt, scope));
    }
    if (url.pathname === "/leave") return html(leavePage(endSession!));
    if (url.pathname === "/signed-out") return html(page("<h1>Signed out at the client</h1>"));
    if (url.pathname !== "/callback") {
      others.push(url.pathname);
      return response.writeHead(404).end();
    }
    callbacks.push(url.searchParams);
    // Away from the address with the code, which a browser error message would print.
    return redirect("/done");
  });

  return {
    ...(await listenLocally(server)),
    host: CLIENT_HOST,
    spki,
    attempts,
    callbacks,
    others,
    use(discovered: client.Configuration, requested = "openid") {
      config = discovered;
      scope = requested;
    },
    leaveWith(url: URL) {
      endSession = url;
    },
  };
}
