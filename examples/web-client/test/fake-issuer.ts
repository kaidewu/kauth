import { execFileSync } from "node:child_process";
import { createHash, generateKeyPairSync, type KeyObject, randomBytes, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import type { IncomingMessage, ServerResponse } from "node:http";
import { createServer } from "node:https";
import type { AddressInfo } from "node:net";
import { join } from "node:path";

export const CLIENT_ID = "3f0c6c2e-8a51-4d0e-9a57-1c6f2b9d7e41";
export const CLIENT_SECRET = "invented-client-secret-0123456789abcdef";
export const SUBJECT = "9b2d4a10-5c3e-4f7a-8e21-6d0b7c9a1f35";

/** How the next token answer differs from a good one. */
export interface Answer {
  /** Changes merged into the claims; an `undefined` member is left out. */
  claims?: (now: number) => Record<string, unknown>;
  wrongKey?: boolean;
  noIdToken?: boolean;
  tokenError?: boolean;
}

export interface FakeIssuer {
  issuer: string;
  caFile: string;
  /** Set by the test from the authorization request. */
  expected: { nonce: string; challenge: string };
  answer: Answer;
  /** The issuer's clock in milliseconds; the real one when unset. */
  now?: number;
  tokenRequests: number;
  /** Every verifier received and token issued; none may show up at the client's surface. */
  secrets: string[];
  close(): Promise<void>;
}

const base64url = (value: object) => Buffer.from(JSON.stringify(value)).toString("base64url");

function certificate(dir: string) {
  const keyFile = join(dir, "issuer.key");
  const caFile = join(dir, "issuer.crt");
  execFileSync(
    "openssl",
    [
      ...["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1"],
      ...["-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"],
      ...["-keyout", keyFile, "-out", caFile],
    ],
    { stdio: "ignore" },
  );
  return { key: readFileSync(keyFile), cert: readFileSync(caFile), caFile };
}

function idToken(fake: FakeIssuer, key: KeyObject): string {
  const now = Math.floor((fake.now ?? Date.now()) / 1000);
  const claims = {
    iss: fake.issuer,
    sub: SUBJECT,
    aud: CLIENT_ID,
    iat: now,
    exp: now + 300,
    auth_time: now - 60,
    nonce: fake.expected.nonce,
    ...fake.answer.claims?.(now),
  };
  const input = `${base64url({ alg: "RS256", kid: "fake" })}.${base64url(claims)}`;
  return `${input}.${sign("sha256", Buffer.from(input), key).toString("base64url")}`;
}

async function readBody(request: IncomingMessage): Promise<string> {
  let body = "";
  for await (const chunk of request) body += chunk;
  return body;
}

function json(response: ServerResponse, status: number, body: object) {
  response.writeHead(status, { "content-type": "application/json", "cache-control": "no-store" });
  response.end(JSON.stringify(body));
}

export async function startFakeIssuer(dir: string): Promise<FakeIssuer> {
  const tls = certificate(dir);
  const real = generateKeyPairSync("rsa", { modulusLength: 2048 });
  // Same `kid` as the published key, so that only the signature check can tell.
  const other = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const basic = `Basic ${Buffer.from(
    [CLIENT_ID, CLIENT_SECRET].map((half) => half.replaceAll("-", "%2D")).join(":"),
  ).toString("base64")}`;

  const server = createServer(tls, async (request, response) => {
    const { issuer } = fake;
    if (request.url === "/.well-known/openid-configuration") {
      return json(response, 200, {
        issuer,
        authorization_endpoint: `${issuer}/oidc/authorize`,
        token_endpoint: `${issuer}/oidc/token`,
        jwks_uri: `${issuer}/oidc/jwks`,
        end_session_endpoint: `${issuer}/oidc/logout`,
        response_types_supported: ["code"],
        subject_types_supported: ["public"],
        id_token_signing_alg_values_supported: ["RS256"],
        token_endpoint_auth_methods_supported: ["client_secret_basic"],
        code_challenge_methods_supported: ["S256"],
        authorization_response_iss_parameter_supported: true,
      });
    }
    if (request.url === "/oidc/jwks") {
      const jwk = real.publicKey.export({ format: "jwk" });
      return json(response, 200, { keys: [{ ...jwk, kid: "fake", alg: "RS256", use: "sig" }] });
    }
    if (request.url !== "/oidc/token") return json(response, 404, {});

    fake.tokenRequests += 1;
    const verifier = new URLSearchParams(await readBody(request)).get("code_verifier") ?? "";
    const challenge = createHash("sha256").update(verifier).digest("base64url");
    if (
      fake.answer.tokenError ||
      request.headers.authorization !== basic ||
      challenge !== fake.expected.challenge
    ) {
      return json(response, 400, { error: "invalid_grant" });
    }
    const accessToken = randomBytes(32).toString("hex");
    const token = idToken(fake, (fake.answer.wrongKey ? other : real).privateKey);
    fake.secrets.push(verifier, accessToken, token);
    json(response, 200, {
      access_token: accessToken,
      token_type: "Bearer",
      expires_in: 300,
      id_token: fake.answer.noIdToken ? undefined : token,
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));

  const fake: FakeIssuer = {
    issuer: `https://localhost:${(server.address() as AddressInfo).port}`,
    caFile: tls.caFile,
    expected: { nonce: "", challenge: "" },
    answer: {},
    tokenRequests: 0,
    secrets: [],
    close: () =>
      new Promise<void>((resolve) => {
        server.close(() => resolve());
        server.closeAllConnections();
      }),
  };
  return fake;
}
