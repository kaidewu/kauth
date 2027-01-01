import { ERROR_CODES } from "../types/api";
import type { ApiFailure, ApiResult, ErrorResponse } from "../types/api";

const TIMEOUT_MS = 15_000;

export interface JsonRequest {
  method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  path: string;
  body?: unknown;
  /** Sent as it is, instead of `body`. */
  bytes?: string | Blob;
  expected: number;
  credentials: RequestCredentials;
}

export const readJson = <T>(response: Response) => response.json() as Promise<T>;

export const readNothing = async () => undefined;

export async function send<T>(
  fetcher: typeof fetch,
  { method, path, body, bytes, expected, credentials }: JsonRequest,
  read: (response: Response) => Promise<T>,
  refusal?: (body: unknown) => object,
): Promise<ApiResult<T>> {
  const type = bytes === undefined ? "application/json" : "application/octet-stream";
  const sent = bytes ?? (body === undefined ? undefined : JSON.stringify(body));
  try {
    const response = await fetcher(path, {
      method,
      ...(sent === undefined ? {} : { headers: { "content-type": type }, body: sent }),
      cache: "no-store",
      credentials,
      signal: AbortSignal.timeout(TIMEOUT_MS),
    });
    if (response.status !== expected) {
      const answer = (await response.json()) as unknown;
      return { ok: false, error: failure(answer), ...refusal?.(answer) };
    }
    return { ok: true, value: await read(response) };
  } catch {
    return { ok: false, error: "no_answer" };
  }
}

function failure(answer: unknown): ApiFailure {
  const body = answer as Partial<ErrorResponse> | null;
  return ERROR_CODES.find((code) => code === body?.error) ?? "no_answer";
}
