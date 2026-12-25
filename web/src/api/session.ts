import { readJson, readNothing, send, type JsonRequest } from "./http";
import type { ApiResult } from "../types/api";
import type {
  BeginSignInRequest,
  BeginSignInResponse,
  FinishSignInRequest,
  SessionResponse,
} from "../types/session";

export interface SessionApi {
  begin(request: BeginSignInRequest): Promise<ApiResult<BeginSignInResponse>>;
  finish(request: FinishSignInRequest): Promise<ApiResult<SessionResponse>>;
  read(): Promise<ApiResult<SessionResponse>>;
  end(): Promise<ApiResult<void>>;
}

export function createSessionApi(fetcher: typeof fetch): SessionApi {
  const call = <T>(
    request: Omit<JsonRequest, "credentials">,
    read: (response: Response) => Promise<T>,
  ) => send(fetcher, { ...request, credentials: "same-origin" }, read);

  return {
    begin: (body) =>
      call(
        { method: "POST", path: "/api/v1/sign-in/options", body, expected: 200 },
        readJson<BeginSignInResponse>,
      ),
    finish: (body) =>
      call(
        { method: "POST", path: "/api/v1/sign-in/credential", body, expected: 200 },
        readJson<SessionResponse>,
      ),
    read: () =>
      call({ method: "GET", path: "/api/v1/session", expected: 200 }, readJson<SessionResponse>),
    end: () => call({ method: "DELETE", path: "/api/v1/session", expected: 204 }, readNothing),
  };
}
