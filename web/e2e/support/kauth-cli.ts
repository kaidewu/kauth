import { spawnSync } from "node:child_process";

export interface CliResult {
  status: number | null;
  code: string | undefined;
  stderr: string;
}

/** The operator path: the real binary, username on stdin, code on stdout. */
export function runKauth(
  command: "bootstrap-admin" | "reissue-admin-code" | "recover-admin",
  username?: string,
): CliResult {
  const binary = process.env.KAUTH_E2E_BINARY;
  if (!binary) throw new Error("run through tests/enrollment_browser.rs");
  const result = spawnSync(binary, [command], {
    input: username ? `${username}\n` : "",
    encoding: "utf8",
    timeout: 30_000,
  });
  return {
    status: result.status,
    code: /^code: (\S+)$/m.exec(result.stdout)?.[1],
    stderr: result.stderr,
  };
}
