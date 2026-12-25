import { execFileSync } from "node:child_process";
import { createHash, X509Certificate } from "node:crypto";
import { readFileSync } from "node:fs";
import { request } from "node:http";
import { createServer, type Server } from "node:https";
import type { AddressInfo } from "node:net";
import { join } from "node:path";

export interface HttpsProxy {
  port: number;
  spki: string;
  cert: Buffer;
  close(): Promise<void>;
}

/** A per-run certificate for `host`, in files named after it. */
export function makeCertificate(dir: string, host: string) {
  const keyFile = join(dir, `${host}.key`);
  const certFile = join(dir, `${host}.crt`);
  execFileSync(
    "openssl",
    [
      ...["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1"],
      ...["-subj", `/CN=${host}`, "-addext", `subjectAltName=DNS:${host}`],
      ...["-keyout", keyFile, "-out", certFile],
    ],
    { stdio: "ignore" },
  );
  const cert = readFileSync(certFile);
  return { key: readFileSync(keyFile), cert, spki: spkiHash(cert) };
}

/** The value Chrome takes in `--ignore-certificate-errors-spki-list`. */
export const spkiHash = (cert: Buffer) =>
  createHash("sha256")
    .update(new X509Certificate(cert).publicKey.export({ type: "spki", format: "der" }))
    .digest("base64");

export async function listenLocally(server: Server) {
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    port: (server.address() as AddressInfo).port,
    close: () =>
      new Promise<void>((resolve) => {
        server.close(() => resolve());
        server.closeAllConnections();
      }),
  };
}

/** Terminates TLS for `host` and forwards to the local service. */
export async function startHttpsProxy(
  dir: string,
  host: string,
  upstreamPort: number,
): Promise<HttpsProxy> {
  const { key, cert, spki } = makeCertificate(dir, host);
  const server = createServer({ key, cert }, (incoming, outgoing) => {
    const { method, url: path, headers } = incoming;
    const upstream = request(
      { host: "127.0.0.1", port: upstreamPort, method, path, headers },
      (response) => {
        outgoing.writeHead(response.statusCode ?? 502, response.headers);
        response.pipe(outgoing);
      },
    );
    upstream.on("error", () => outgoing.destroy());
    incoming.pipe(upstream);
  });
  return { ...(await listenLocally(server)), spki, cert };
}
