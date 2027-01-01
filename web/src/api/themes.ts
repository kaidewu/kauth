import { readJson, readNothing, send, type JsonRequest } from "./http";
import type { ApiFailure, ApiResult } from "../types/api";
import type {
  AssignThemeRequest,
  CreateThemeRequest,
  RenameThemeRequest,
  SavedThemeResponse,
  ThemeDetailResponse,
  ThemeDraftResponse,
  ThemeFaultResponse,
  ThemeOverviewResponse,
} from "../types/theme";

export type PublishResult =
  | { ok: true; value: undefined }
  | { ok: false; error: ApiFailure; faults?: ThemeFaultResponse[] };

export interface PreviewTarget {
  themeId: string;
  version: string;
}

export type PreviewName = "sign-in" | "denied";

const theme = (themeId: string) => `/api/v1/themes/${encodeURIComponent(themeId)}`;
const on = (base: string) => `?base=${encodeURIComponent(base)}`;

export const previewPath = ({ themeId, version }: PreviewTarget, page: PreviewName) =>
  `${theme(themeId)}/preview/${page}${on(version)}`;

export interface ThemesApi {
  create(request: CreateThemeRequest): Promise<ApiResult<ThemeDraftResponse>>;
  read(themeId: string): Promise<ApiResult<ThemeDetailResponse>>;
  save(
    themeId: string,
    file: string,
    base: string,
    body: string | Blob,
  ): Promise<ApiResult<SavedThemeResponse>>;
  /** Fonts and images only. */
  remove(themeId: string, file: string, base: string): Promise<ApiResult<SavedThemeResponse>>;
  publish(themeId: string, base: string): Promise<PublishResult>;
  /** Whether the page can be shown; a frame cannot be asked. */
  preview(target: PreviewTarget, page: PreviewName): Promise<PublishResult>;
  discard(themeId: string, base: string): Promise<ApiResult<undefined>>;
  rename(themeId: string, name: string): Promise<ApiResult<undefined>>;
  /** The whole theme; `remove` is for one file. */
  destroy(themeId: string): Promise<ApiResult<undefined>>;
  list(): Promise<ApiResult<ThemeOverviewResponse>>;
  assignDefault(themeId: string): Promise<ApiResult<undefined>>;
  assign(clientId: string, themeId: string): Promise<ApiResult<undefined>>;
  /** Back to the default. */
  clear(clientId: string): Promise<ApiResult<undefined>>;
}

export function createThemesApi(fetcher: typeof fetch): ThemesApi {
  const application = (clientId: string) =>
    `/api/v1/applications/${encodeURIComponent(clientId)}/theme`;
  const change = (method: "PUT" | "DELETE", path: string, themeId?: string) => {
    const body: AssignThemeRequest | undefined =
      themeId === undefined ? undefined : { theme_id: themeId };
    const request: JsonRequest = {
      method,
      path,
      body,
      expected: 204,
      credentials: "same-origin",
    };
    return send(fetcher, request, readNothing);
  };

  const faults = (answer: unknown) => {
    const found = (answer as { faults?: unknown } | null)?.faults;
    return Array.isArray(found) ? { faults: found as ThemeFaultResponse[] } : {};
  };

  return {
    create: (body) =>
      send(
        fetcher,
        { method: "POST", path: "/api/v1/themes", body, expected: 201, credentials: "same-origin" },
        readJson<ThemeDraftResponse>,
      ),
    read: (themeId) =>
      send(
        fetcher,
        { method: "GET", path: theme(themeId), expected: 200, credentials: "same-origin" },
        readJson<ThemeDetailResponse>,
      ),
    save: (themeId, file, base, body) =>
      send(
        fetcher,
        {
          method: "PUT",
          path: `${theme(themeId)}/files/${encodeURIComponent(file)}${on(base)}`,
          bytes: body,
          expected: 200,
          credentials: "same-origin",
        },
        readJson<SavedThemeResponse>,
      ),
    remove: (themeId, file, base) =>
      send(
        fetcher,
        {
          method: "DELETE",
          path: `${theme(themeId)}/files/${encodeURIComponent(file)}${on(base)}`,
          expected: 200,
          credentials: "same-origin",
        },
        readJson<SavedThemeResponse>,
      ),
    publish: (themeId, base) =>
      send(
        fetcher,
        {
          method: "POST",
          path: `${theme(themeId)}/publication${on(base)}`,
          expected: 204,
          credentials: "same-origin",
        },
        readNothing,
        faults,
      ),
    preview: (target, page) =>
      send(
        fetcher,
        {
          method: "GET",
          path: previewPath(target, page),
          expected: 200,
          credentials: "same-origin",
        },
        async (response) => void (await response.body?.cancel()),
        faults,
      ),
    discard: (themeId, base) =>
      send(
        fetcher,
        {
          method: "DELETE",
          path: `${theme(themeId)}/draft${on(base)}`,
          expected: 204,
          credentials: "same-origin",
        },
        readNothing,
      ),
    rename: (themeId, name) => {
      const body: RenameThemeRequest = { name };
      return send(
        fetcher,
        {
          method: "PATCH",
          path: theme(themeId),
          body,
          expected: 204,
          credentials: "same-origin",
        },
        readNothing,
      );
    },
    destroy: (themeId) =>
      send(
        fetcher,
        { method: "DELETE", path: theme(themeId), expected: 204, credentials: "same-origin" },
        readNothing,
      ),
    list: () =>
      send(
        fetcher,
        { method: "GET", path: "/api/v1/themes", expected: 200, credentials: "same-origin" },
        readJson<ThemeOverviewResponse>,
      ),
    assignDefault: (themeId) => change("PUT", "/api/v1/default-theme", themeId),
    assign: (clientId, themeId) => change("PUT", application(clientId), themeId),
    clear: (clientId) => change("DELETE", application(clientId)),
  };
}
