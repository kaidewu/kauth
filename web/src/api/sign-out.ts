import { readJson, send } from "./http";
import type { ApiResult } from "../types/api";
import type { SignOutCallRequest, SignOutCallResponse } from "../types/sign-out";

export interface SignOutApi {
  signOut(request: SignOutCallRequest): Promise<ApiResult<SignOutCallResponse>>;
}

export function createSignOutApi(fetcher: typeof fetch): SignOutApi {
  return {
    signOut: (body) =>
      send(
        fetcher,
        {
          method: "POST",
          path: "/api/v1/sign-out",
          body,
          expected: 200,
          credentials: "same-origin",
        },
        readJson<SignOutCallResponse>,
      ),
  };
}
