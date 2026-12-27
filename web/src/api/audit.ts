import { readJson, send } from "./http";
import type { ApiResult } from "../types/api";
import type { AuditEventListResponse, AuditQuery } from "../types/audit";

export interface AuditApi {
  list(query: AuditQuery): Promise<ApiResult<AuditEventListResponse>>;
}

export function createAuditApi(fetcher: typeof fetch): AuditApi {
  return {
    list: ({ before, operation, subject }) => {
      const query = new URLSearchParams();
      if (before !== undefined) query.set("before", String(before));
      if (operation !== undefined) query.set("operation", operation);
      if (subject !== undefined) query.set(`${subject.kind}_id`, subject.id);
      const path = `/api/v1/audit-events${query.size ? `?${query}` : ""}`;
      return send(
        fetcher,
        { method: "GET", path, expected: 200, credentials: "same-origin" },
        readJson<AuditEventListResponse>,
      );
    },
  };
}
