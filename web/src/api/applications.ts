import { readJson, readNothing, send, type JsonRequest } from "./http";
import type { ApiResult } from "../types/api";
import type {
  ApplicationListResponse,
  ApplicationRegistrationResponse,
  ApplicationResponse,
  EditApplicationRequest,
  RegisterApplicationRequest,
} from "../types/application";
import type { GroupListResponse } from "../types/group";

export interface ApplicationsApi {
  list(): Promise<ApiResult<ApplicationListResponse>>;
  register(
    request: RegisterApplicationRequest,
  ): Promise<ApiResult<ApplicationRegistrationResponse>>;
  edit(
    clientId: string,
    request: EditApplicationRequest,
  ): Promise<ApiResult<ApplicationResponse>>;
  renewSecret(clientId: string): Promise<ApiResult<ApplicationRegistrationResponse>>;
  remove(clientId: string): Promise<ApiResult<undefined>>;
  groups(clientId: string): Promise<ApiResult<GroupListResponse>>;
  allowGroup(clientId: string, groupId: string): Promise<ApiResult<undefined>>;
  removeGroup(clientId: string, groupId: string): Promise<ApiResult<undefined>>;
}

export function createApplicationsApi(fetcher: typeof fetch): ApplicationsApi {
  const path = "/api/v1/applications";
  const call = <T>(request: Omit<JsonRequest, "credentials">) =>
    send(fetcher, { ...request, credentials: "same-origin" }, readJson<T>);
  const application = (clientId: string) => `${path}/${encodeURIComponent(clientId)}`;
  const groups = (clientId: string) => `${application(clientId)}/groups`;
  const change = (method: "PUT" | "DELETE", clientId: string, groupId: string) =>
    send(
      fetcher,
      {
        method,
        path: `${groups(clientId)}/${encodeURIComponent(groupId)}`,
        expected: 204,
        credentials: "same-origin",
      },
      readNothing,
    );

  return {
    list: () => call({ method: "GET", path, expected: 200 }),
    register: (body) => call({ method: "POST", path, body, expected: 201 }),
    edit: (clientId, body) =>
      call({ method: "PUT", path: application(clientId), body, expected: 200 }),
    renewSecret: (clientId) =>
      call({ method: "POST", path: `${application(clientId)}/secret`, expected: 200 }),
    remove: (clientId) =>
      send(
        fetcher,
        {
          method: "DELETE",
          path: application(clientId),
          expected: 204,
          credentials: "same-origin",
        },
        readNothing,
      ),
    groups: (clientId) => call({ method: "GET", path: groups(clientId), expected: 200 }),
    allowGroup: (clientId, groupId) => change("PUT", clientId, groupId),
    removeGroup: (clientId, groupId) => change("DELETE", clientId, groupId),
  };
}
