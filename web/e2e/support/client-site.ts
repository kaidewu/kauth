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
) {
  const url = client.buildAuthorizationUrl(config, {
    redirect_uri: flaw === "callback" ? `${CLIENT_ORIGIN}/other` : CALLBACK,
    scope: "openid",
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

/** A client application: a page with links, `/login` and the callback. */
export async function startClientSite(dir: string) {
  const { key, cert, spki } = makeCertificate(dir, CLIENT_HOST);
  const attempts: Attempt[] = [];
  const callbacks: URLSearchParams[] = [];
  /** Every other path that was asked for. */
  const others: string[] = [];
  let config: client.Configuration | undefined;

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
      return redirect(await authorizationUrl(config!, url.searchParams.get("flaw"), attempt));
    }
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
    use(discovered: client.Configuration) {
      config = discovered;
    },
  };
}
