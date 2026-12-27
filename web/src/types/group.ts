import type { AccountResponse } from "./account";

export interface CreateGroupRequest {
  name: string;
}

export interface RenameGroupRequest {
  name: string;
}

export interface GroupResponse {
  id: string;
  name: string;
}

export interface GroupListResponse {
  groups: GroupResponse[];
}

export interface GroupMemberListResponse {
  members: AccountResponse[];
}
