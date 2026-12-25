// Preload for tests: `node --import <this file>` with `CLOCK_FILE` set. Empty file: the real
// clock. Digits: exactly that time in milliseconds, frozen.
import { readFileSync } from "node:fs";

const real = Date.now;

Date.now = () => {
  const text = readFileSync(process.env.CLOCK_FILE ?? "", "utf8").trim();
  if (text === "") return real();
  if (!/^\d+$/.test(text)) throw new Error("malformed clock file");
  return Number(text);
};
