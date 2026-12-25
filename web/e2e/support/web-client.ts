import { type ChildProcess, spawn } from "node:child_process";
import { writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { type AddressInfo, connect, createServer as createTcpServer, type Socket } from "node:net";
import type { Duplex } from "node:stream";
import { fileURLToPath } from "node:url";
import { HOST, ORIGIN, scratch } from "./browser";
import { CLIENT_HOST } from "./client-site";
import { startHttpsProxy } from "./https-proxy";

const SERVER = fileURLToPath(new URL("../../../examples/web-client/src/server.ts", import.meta.url));
const CLOCK = fileURLToPath(new URL("../../../examples/web-client/test/clock.ts", import.meta.url));

function reservePort(): Promise<number> {
  const probe = createTcpServer();
  return new Promise((resolve) => {
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address() as AddressInfo;
      probe.close(() => resolve(port));
    });
  });
}

/** TLS for the example's host, in front of the port the example will listen on. */
export async function startClientFront(dir: string, host = CLIENT_HOST) {
  const upstreamPort = await reservePort();
  const proxy = await startHttpsProxy(dir, host, upstreamPort);
  return { ...proxy, host, upstreamPort };
}

/** A `CONNECT` proxy that reaches Kauth's TLS proxy and nothing else. */
async function startTunnel(kauthPort: number) {
  const sockets = new Set<Duplex | Socket>();
  const server = createServer();
  server.on("connect", (request, socket, head) => {
    if (request.url !== `${HOST}:443`) return socket.destroy();
    const upstream = connect(kauthPort, "127.0.0.1", () => {
      socket.write("HTTP/1.1 200 Connection Established\r\n\r\n");
      upstream.write(head);
      socket.pipe(upstream).pipe(socket);
    });
    for (const end of [socket, upstream]) {
      sockets.add(end);
      end.on("error", () => {
        socket.destroy();
        upstream.destroy();
      });
    }
  });
  const listen = (port: number) =>
    new Promise<void>((resolve) => server.listen(port, "127.0.0.1", resolve));
  await listen(0);
  const { port } = server.address() as AddressInfo;
  return {
    url: `http://127.0.0.1:${port}`,
    close() {
      return new Promise<void>((resolve) => {
        server.close(() => resolve());
        for (const socket of sockets) socket.destroy();
        sockets.clear();
      });
    },
    /** On the same port, which the example learned at its start. */
    reopen: () => listen(port),
  };
}

export interface ExampleClient {
  /** Everything the example wrote. */
  output(): string;
  close(): void;
  /** Freezes the example's clock at this time in milliseconds; without one, the real clock. */
  setClock(ms?: number): void;
  /** Cuts the example off from Kauth until `reopenTunnel`. */
  closeTunnel(): Promise<void>;
  reopenTunnel(): Promise<void>;
}

/** The unmodified example, configured through its environment; the preload moves its clock. */
export async function startExampleClient(settings: {
  clientId: string;
  clientSecret: string;
  port: number;
  kauthPort: number;
  host?: string;
}): Promise<ExampleClient> {
  const host = settings.host ?? CLIENT_HOST;
  const secretFile = scratch(`${host}.secret`);
  writeFileSync(secretFile, settings.clientSecret, { mode: 0o600 });
  const clockFile = scratch(`${host}.clock`);
  const setClock = (ms?: number) => writeFileSync(clockFile, ms === undefined ? "" : String(ms));
  setClock();
  const tunnel = await startTunnel(settings.kauthPort);
  let output = "";
  const child: ChildProcess = spawn(process.execPath, ["--import", CLOCK, SERVER], {
    env: {
      PATH: process.env.PATH,
      CLOCK_FILE: clockFile,
      NODE_USE_ENV_PROXY: "1",
      HTTPS_PROXY: tunnel.url,
      NODE_EXTRA_CA_CERTS: scratch(`${HOST}.crt`),
      KAUTH_ISSUER: ORIGIN,
      CLIENT_ID: settings.clientId,
      CLIENT_SECRET_FILE: secretFile,
      PUBLIC_URL: `https://${host}`,
      PORT: String(settings.port),
    },
  });
  const close = () => {
    child.kill();
    tunnel.close();
  };
  await new Promise<void>((resolve, reject) => {
    const read = (chunk: Buffer) => {
      output += chunk;
      if (output.includes("listening on")) resolve();
    };
    child.stdout?.on("data", read);
    child.stderr?.on("data", read);
    child.once("exit", () => reject(new Error("the example client did not start")));
  }).catch((error: unknown) => {
    close();
    throw error;
  });
  return {
    output: () => output,
    close,
    setClock,
    closeTunnel: tunnel.close,
    reopenTunnel: tunnel.reopen,
  };
}
