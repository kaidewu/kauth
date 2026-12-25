import { readJson, readNothing, send, type JsonRequest } from "./http";
import type { ApiResult } from "../types/api";
import type {
  AccountActivationResponse,
  AccountListResponse,
  AccountResponse,
  AccountSessionListResponse,
  CreateAccountRequest,
  RenameAccountRequest,
} from "../types/account";

export interface AccountsApi {
  list(): Promise<ApiResult<AccountListResponse>>;
  create(request: CreateAccountRequest): Promise<ApiResult<AccountActivationResponse>>;
  reissue(accountId: string): Promise<ApiResult<AccountActivationResponse>>;
  rename(accountId: string, request: RenameAccountRequest): Promise<ApiResult<AccountResponse>>;
  disable(accountId: string): Promise<ApiResult<AccountResponse>>;
  recover(accountId: string): Promise<ApiResult<AccountActivationResponse>>;
  sessions(accountId: string): Promise<ApiResult<AccountSessionListResponse>>;
  revokeSession(accountId: string, sessionId: string): Promise<ApiResult<undefined>>;
}

export function createAccountsApi(fetcher: typeof fetch): AccountsApi {
  const call = <T>(request: Omit<JsonRequest, "credentials">) =>
    send(fetcher, { ...request, credentials: "same-origin" }, readJson<T>);
  const path = (accountId: string) => `/api/v1/accounts/${encodeURIComponent(accountId)}`;

  return {
    list: () => call({ method: "GET", path: "/api/v1/accounts", expected: 200 }),
    create: (body) => call({ method: "POST", path: "/api/v1/accounts", body, expected: 201 }),
    reissue: (accountId) =>
      call({
        method: "POST",
        path: `${path(accountId)}/activation-code`,
        expected: 200,
      }),
    rename: (accountId, body) =>
      call({ method: "PATCH", path: path(accountId), body, expected: 200 }),
    disable: (accountId) =>
      call({ method: "POST", path: `${path(accountId)}/disable`, expected: 200 }),
    recover: (accountId) =>
      call({ method: "POST", path: `${path(accountId)}/recover`, expected: 200 }),
    sessions: (accountId) =>
      call({ method: "GET", path: `${path(accountId)}/sessions`, expected: 200 }),
    revokeSession: (accountId, sessionId) =>
      send(
        fetcher,
        {
          method: "DELETE",
          path: `${path(accountId)}/sessions/${encodeURIComponent(sessionId)}`,
          expected: 204,
          credentials: "same-origin",
        },
        readNothing,
      ),
  };
}
