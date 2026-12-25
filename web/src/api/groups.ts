import { readJson, readNothing, send, type JsonRequest } from "./http";
import type { ApiResult } from "../types/api";
import type {
  CreateGroupRequest,
  GroupListResponse,
  GroupMemberListResponse,
  GroupResponse,
} from "../types/group";

export interface GroupsApi {
  list(): Promise<ApiResult<GroupListResponse>>;
  create(request: CreateGroupRequest): Promise<ApiResult<GroupResponse>>;
  members(groupId: string): Promise<ApiResult<GroupMemberListResponse>>;
  addMember(groupId: string, accountId: string): Promise<ApiResult<undefined>>;
  removeMember(groupId: string, accountId: string): Promise<ApiResult<undefined>>;
}

export function createGroupsApi(fetcher: typeof fetch): GroupsApi {
  const call = <T>(request: Omit<JsonRequest, "credentials">) =>
    send(fetcher, { ...request, credentials: "same-origin" }, readJson<T>);
  const members = (groupId: string) => `/api/v1/groups/${encodeURIComponent(groupId)}/members`;
  const change = (method: "PUT" | "DELETE", groupId: string, accountId: string) =>
    send(
      fetcher,
      {
        method,
        path: `${members(groupId)}/${encodeURIComponent(accountId)}`,
        expected: 204,
        credentials: "same-origin",
      },
      readNothing,
    );

  return {
    list: () => call({ method: "GET", path: "/api/v1/groups", expected: 200 }),
    create: (body) => call({ method: "POST", path: "/api/v1/groups", body, expected: 201 }),
    members: (groupId) => call({ method: "GET", path: members(groupId), expected: 200 }),
    addMember: (groupId, accountId) => change("PUT", groupId, accountId),
    removeMember: (groupId, accountId) => change("DELETE", groupId, accountId),
  };
}
