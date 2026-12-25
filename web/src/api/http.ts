import { ERROR_CODES } from "../types/api";
import type { ApiFailure, ApiResult, ErrorResponse } from "../types/api";

const TIMEOUT_MS = 15_000;

export interface JsonRequest {
  method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  path: string;
  body?: unknown;
  expected: number;
  credentials: RequestCredentials;
}

export const readJson = <T>(response: Response) => response.json() as Promise<T>;

export const readNothing = async () => undefined;

export async function send<T>(
  fetcher: typeof fetch,
  { method, path, body, expected, credentials }: JsonRequest,
  read: (response: Response) => Promise<T>,
): Promise<ApiResult<T>> {
  try {
    const response = await fetcher(path, {
      method,
      ...(body === undefined
        ? {}
        : { headers: { "content-type": "application/json" }, body: JSON.stringify(body) }),
      cache: "no-store",
      credentials,
      signal: AbortSignal.timeout(TIMEOUT_MS),
    });
    if (response.status !== expected) {
      return { ok: false, error: await failure(response) };
    }
    return { ok: true, value: await read(response) };
  } catch {
    return { ok: false, error: "no_answer" };
  }
}

async function failure(response: Response): Promise<ApiFailure> {
  const body = (await response.json()) as Partial<ErrorResponse> | null;
  return ERROR_CODES.find((code) => code === body?.error) ?? "no_answer";
}
