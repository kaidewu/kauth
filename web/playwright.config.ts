import { join } from "node:path";
import { tmpdir } from "node:os";
import { defineConfig } from "@playwright/test";

// Each file runs through its Rust test in tests/, which passes the file name. Traces, video and screenshots
// would record codes.
export default defineConfig({
  testDir: "e2e",
  testMatch: "**/*.e2e.ts",
  outputDir: join(process.env.KAUTH_E2E_DIR ?? tmpdir(), "playwright"),
  preserveOutput: "never",
  reporter: "list",
  workers: 1,
  retries: 0,
  timeout: 90_000,
  expect: { timeout: 15_000 },
  use: { trace: "off", video: "off", screenshot: "off" },
});
