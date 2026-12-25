import { readFileSync } from "node:fs";
import { request } from "node:https";
import { expect } from "@playwright/test";
import { createRemoteJWKSet, customFetch as joseFetch } from "jose";
import * as client from "openid-client";
import { env, HOST, ORIGIN, scratch } from "./browser";
import { startHttpsProxy } from "./https-proxy";

export const AUDIENCE = "test-client";

interface FetchOptions {
  method?: string;
  headers?: Headers | Record<string, string>;
  signal?: AbortSignal;
}

/**
 * Discovers the issuer through the TLS proxy, trusting only its certificate, and returns the
 * standard libraries' view of it: the metadata and the key set behind `jwks_uri`.
 */
export async function discoverIssuer(clientId = AUDIENCE) {
  const proxy = await startHttpsProxy(env("KAUTH_E2E_DIR"), HOST, Number(env("KAUTH_E2E_PORT")));
  const ca = proxy.cert;

  const fetchThroughProxy = (url: string, options: FetchOptions) =>
    new Promise<Response>((resolve, reject) => {
      const target = new URL(url);
      // Every request is dialled to the proxy, so an internal or plain URL must fail here.
      if (target.origin !== ORIGIN) return reject(new Error(`not the public origin: ${url}`));
      const headers = { ...Object.fromEntries(new Headers(options.headers)), host: HOST };
      const outgoing = request(
        {
          host: "127.0.0.1",
          port: proxy.port,
          servername: HOST,
          ca,
          path: target.pathname + target.search,
          method: options.method,
          headers,
          signal: options.signal,
        },
        (incoming) => {
          const chunks: Buffer[] = [];
          incoming.on("data", (chunk: Buffer) => chunks.push(chunk));
          incoming.on("error", reject);
          incoming.on("end", () =>
            resolve(
              new Response(Buffer.concat(chunks), {
                status: incoming.statusCode,
                headers: { "content-type": incoming.headers["content-type"] ?? "" },
              }),
            ),
          );
        },
      );
      outgoing.on("error", reject);
      outgoing.end();
    });

  const config = await client.discovery(new URL(ORIGIN), clientId, undefined, undefined, {
    [client.customFetch]: fetchThroughProxy,
  });
  const metadata = config.serverMetadata();
  expect(metadata.issuer).toBe(ORIGIN);
  const keys = createRemoteJWKSet(new URL(metadata.jwks_uri!), {
    [joseFetch]: fetchThroughProxy,
  });

  return { config, keys, close: () => proxy.close() };
}

/** The token Rust signed once, before the first start. */
export const signedToken = () => readFileSync(scratch("token"), "utf8");
