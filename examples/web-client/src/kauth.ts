import * as client from "openid-client";

/** What must survive between the redirect to Kauth and the callback. Stays on the server. */
export interface PendingSignIn {
  state: string;
  nonce: string;
  verifier: string;
}

export interface Identity {
  iss: string;
  sub: string;
  expiresAt: number;
  /** Kept on the server, to tell Kauth which session to close at sign-out. */
  idToken: string;
}

export class KauthClient {
  readonly #config: client.Configuration;
  readonly #callback: string;

  private constructor(config: client.Configuration, callback: string) {
    this.#config = config;
    this.#callback = callback;
  }

  static async discover(issuer: URL, clientId: string, secret: string, callback: string) {
    const config = await client.discovery(
      issuer,
      clientId,
      // The library allows 30 seconds past `exp` unless told otherwise.
      { [client.clockTolerance]: 0 },
      client.ClientSecretBasic(secret),
    );
    // By default the library trusts TLS and does not check the ID token signature.
    client.enableNonRepudiationChecks(config);
    return new KauthClient(config, callback);
  }

  /** `prompt: "none"` asks Kauth to answer without showing a page. */
  async begin(prompt?: "none") {
    const pending: PendingSignIn = {
      state: client.randomState(),
      nonce: client.randomNonce(),
      verifier: client.randomPKCECodeVerifier(),
    };
    const url = client.buildAuthorizationUrl(this.#config, {
      redirect_uri: this.#callback,
      scope: "openid",
      state: pending.state,
      nonce: pending.nonce,
      code_challenge: await client.calculatePKCECodeChallenge(pending.verifier),
      code_challenge_method: "S256",
      ...(prompt && { prompt }),
    });
    return { pending, url };
  }

  /** `query` is what arrived; the rest of the URL is the configured callback. */
  async redeem(query: string, pending: PendingSignIn): Promise<Identity> {
    const url = new URL(this.#callback);
    url.search = query;
    const tokens = await client.authorizationCodeGrant(this.#config, url, {
      expectedState: pending.state,
      expectedNonce: pending.nonce,
      pkceCodeVerifier: pending.verifier,
      idTokenExpected: true,
    });
    const claims = tokens.claims();
    const idToken = tokens.id_token;
    if (!claims || !idToken) throw new Error("no ID token");
    // The access token is dropped here.
    return { iss: claims.iss, sub: claims.sub, expiresAt: claims.exp, idToken };
  }

  /** Where the browser goes so that Kauth closes its own session too. */
  endSession(idToken: string | undefined, returnTo: string): URL {
    return client.buildEndSessionUrl(this.#config, {
      post_logout_redirect_uri: returnTo,
      ...(idToken && { id_token_hint: idToken }),
    });
  }
}

/** Kauth itself said that the user may not be signed in. */
export function denial(error: unknown): "access_denied" | "login_required" | undefined {
  if (!(error instanceof client.AuthorizationResponseError)) return undefined;
  return error.error === "access_denied" || error.error === "login_required"
    ? error.error
    : undefined;
}

/** The only part of a library error that may be logged: its `cause` can hold the response. */
export function errorCode(error: unknown): string {
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === "string" ? code : "unknown";
}
