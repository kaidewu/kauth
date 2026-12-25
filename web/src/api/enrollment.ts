import { readJson, readNothing, send } from "./http";
import type { ApiResult } from "../types/api";
import type {
  BeginEnrollmentRequest,
  BeginEnrollmentResponse,
  FinishEnrollmentRequest,
} from "../types/enrollment";

export interface EnrollmentApi {
  begin(request: BeginEnrollmentRequest): Promise<ApiResult<BeginEnrollmentResponse>>;
  finish(request: FinishEnrollmentRequest): Promise<ApiResult<void>>;
}

export function createEnrollmentApi(fetcher: typeof fetch): EnrollmentApi {
  const post = <T>(
    path: string,
    body: unknown,
    expected: number,
    read: (response: Response) => Promise<T>,
  ) => send(fetcher, { method: "POST", path, body, expected, credentials: "omit" }, read);

  return {
    begin: (request) =>
      post("/api/v1/enrollment/options", request, 200, readJson<BeginEnrollmentResponse>),
    finish: (request) => post("/api/v1/enrollment/credential", request, 204, readNothing),
  };
}
