import { readJson, readNothing, send, type JsonRequest } from "./http";
import type { ApiResult } from "../types/api";
import type { BeginEnrollmentResponse, FinishEnrollmentRequest } from "../types/enrollment";
import type {
  PasskeyListResponse,
  PasskeyResponse,
  PasskeyVerificationResponse,
  VerifyPasskeyRequest,
} from "../types/passkey";

export interface PasskeysApi {
  list(): Promise<ApiResult<PasskeyListResponse>>;
  verifyForAdd(): Promise<ApiResult<PasskeyVerificationResponse>>;
  options(request: VerifyPasskeyRequest): Promise<ApiResult<BeginEnrollmentResponse>>;
  add(request: FinishEnrollmentRequest): Promise<ApiResult<PasskeyResponse>>;
  verifyForRemoval(passkeyId: string): Promise<ApiResult<PasskeyVerificationResponse>>;
  remove(passkeyId: string, request: VerifyPasskeyRequest): Promise<ApiResult<void>>;
}

export function createPasskeysApi(fetcher: typeof fetch): PasskeysApi {
  const call = <T>(
    request: Omit<JsonRequest, "credentials">,
    read: (response: Response) => Promise<T> = readJson<T>,
  ) => send(fetcher, { ...request, credentials: "same-origin" }, read);
  const root = "/api/v1/passkeys";
  const path = (passkeyId: string) => `${root}/${encodeURIComponent(passkeyId)}`;

  return {
    list: () => call({ method: "GET", path: root, expected: 200 }),
    verifyForAdd: () => call({ method: "POST", path: `${root}/verification`, expected: 200 }),
    options: (body) => call({ method: "POST", path: `${root}/options`, body, expected: 200 }),
    add: (body) => call({ method: "POST", path: root, body, expected: 201 }),
    verifyForRemoval: (passkeyId) =>
      call({ method: "POST", path: `${path(passkeyId)}/verification`, expected: 200 }),
    remove: (passkeyId, body) =>
      call(
        { method: "POST", path: `${path(passkeyId)}/removal`, body, expected: 204 },
        readNothing,
      ),
  };
}
