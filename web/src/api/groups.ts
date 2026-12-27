import { readJson, readNothing, send, type JsonRequest } from "./http";
import type { ApiResult } from "../types/api";
import type {
  CreateGroupRequest,
  GroupListResponse,
  GroupMemberListResponse,
  GroupResponse,
  RenameGroupRequest,
} from "../types/group";
import type { ApplicationListResponse } from "../types/application";

export interface GroupsApi {
  list(): Promise<ApiResult<GroupListResponse>>;
  create(request: CreateGroupRequest): Promise<ApiResult<GroupResponse>>;
  members(groupId: string): Promise<ApiResult<GroupMemberListResponse>>;
  addMember(groupId: string, accountId: string): Promise<ApiResult<undefined>>;
  removeMember(groupId: string, accountId: string): Promise<ApiResult<undefined>>;
  rename(groupId: string, request: RenameGroupRequest): Promise<ApiResult<GroupResponse>>;
  remove(groupId: string): Promise<ApiResult<undefined>>;
  applications(groupId: string): Promise<ApiResult<ApplicationListResponse>>;
}

export function createGroupsApi(fetcher: typeof fetch): GroupsApi {
  const call = <T>(request: Omit<JsonRequest, "credentials">) =>
    send(fetcher, { ...request, credentials: "same-origin" }, readJson<T>);
  const group = (groupId: string) => `/api/v1/groups/${encodeURIComponent(groupId)}`;
  const members = (groupId: string) => `${group(groupId)}/members`;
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
    rename: (groupId, body) =>
      call({ method: "PATCH", path: group(groupId), body, expected: 200 }),
    remove: (groupId) =>
      send(
        fetcher,
        { method: "DELETE", path: group(groupId), expected: 204, credentials: "same-origin" },
        readNothing,
      ),
    applications: (groupId) =>
      call({ method: "GET", path: `${group(groupId)}/applications`, expected: 200 }),
  };
}
