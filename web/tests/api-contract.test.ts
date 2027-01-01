import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { createAccountsApi, type AccountsApi } from "../src/api/accounts";
import { createApplicationsApi, type ApplicationsApi } from "../src/api/applications";
import { createAuditApi, type AuditApi } from "../src/api/audit";
import { createGroupsApi, type GroupsApi } from "../src/api/groups";
import { createSessionApi, type SessionApi } from "../src/api/session";
import { createThemesApi, type ThemesApi } from "../src/api/themes";
import type { AccountResponse, ActivationCodeResponse } from "../src/types/account";
import { ERROR_CODES, type ApiResult } from "../src/types/api";
import type { ApplicationResponse } from "../src/types/application";
import type { GroupResponse } from "../src/types/group";
import { AUDIT_LABELS } from "../src/views/audit-labels";

interface Schema {
  $ref?: string;
  type?: string | string[];
  properties?: Record<string, Schema>;
  required?: string[];
  additionalProperties?: boolean;
  items?: Schema;
  enum?: unknown[];
}
type Content = { "application/json": { schema: Schema } };
interface Parameter {
  $ref?: string;
  name?: string;
  in?: string;
  schema?: Schema;
}
interface Operation {
  parameters?: Parameter[];
  requestBody?: { content: Partial<Content> & { "application/octet-stream"?: unknown } };
  responses: Record<string, { content?: Content }>;
}

const path = (relative: string) => fileURLToPath(new URL(relative, import.meta.url));
const read = (relative: string) => readFileSync(path(relative), "utf8");
const document = JSON.parse(read("../../src/api/openapi.json")) as {
  paths: Record<string, Record<string, Operation>>;
  components: { responses: Record<string, { content: Content }>; schemas: Record<string, Schema> };
};

function follow(schema: Schema): Schema {
  if (!schema.$ref) return schema;
  const names = schema.$ref.slice(2).split("/");
  return names.reduce<unknown>(
    (node, name) => (node as Record<string, unknown>)[name],
    document,
  ) as Schema;
}

const typeOf = (value: unknown) => {
  if (value === null) return "null";
  if (Array.isArray(value)) return "array";
  return Number.isInteger(value) ? "integer" : typeof value;
};

/** Only the keywords the document uses; any other one fails rather than being skipped. */
function validate(schema: Schema, value: unknown, at = "$"): void {
  for (const [keyword, rule] of Object.entries(schema)) {
    if (keyword === "$ref") {
      validate(follow(schema), value, at);
    } else if (keyword === "type") {
      expect([rule].flat(), at).toContain(typeOf(value));
    } else if (keyword === "properties") {
      for (const [name, nested] of Object.entries(schema.properties!)) {
        const object = value as Record<string, unknown>;
        if (name in object) validate(nested, object[name], `${at}.${name}`);
      }
    } else if (keyword === "required") {
      for (const name of schema.required!) expect(value, at).toHaveProperty(name);
    } else if (keyword === "additionalProperties") {
      expect(rule).toBe(false);
      for (const name of Object.keys(value as object)) {
        expect(Object.keys(schema.properties!), at).toContain(name);
      }
    } else if (keyword === "items") {
      expect(Array.isArray(value), at).toBe(true);
      (value as unknown[]).forEach((item, index) => validate(rule as Schema, item, `${at}[${index}]`));
    } else if (keyword === "enum") {
      expect(rule, at).toContain(value);
    } else if (!["description", "format", "pattern", "examples"].includes(keyword)) {
      throw new Error(`unsupported keyword ${keyword}`);
    }
  }
}

type Cases<Api> = {
  [K in keyof Api]: Api[K] extends (...args: infer A) => Promise<ApiResult<infer R>>
    ? { args: A; reply: R }
    : never;
};

const id = "00000000-0000-0000-0000-000000000001";
const at = "2026-01-02T03:04:05Z";
const member: AccountResponse = {
  id,
  username: "test-member",
  email: null,
  status: "pending",
  is_administrator: false,
};
const activation: ActivationCodeResponse = {
  code: "0123-4567-89AB-CDEF",
  expires_in_seconds: 600,
};
const group: GroupResponse = { id, name: "test-group" };
const application: ApplicationResponse = {
  client_id: id,
  name: "test-wiki",
  callbacks: ["https://app.kauth.test/cb"],
  sign_out_addresses: ["https://app.kauth.test"],
};

const accounts: Cases<AccountsApi> = {
  list: {
    args: [],
    reply: {
      accounts: [
        member,
        { ...member, status: "active", is_administrator: true },
        { ...member, status: "disabled" },
      ],
    },
  },
  create: { args: [{ username: "test-member" }], reply: { account: member, activation } },
  reissue: { args: [id], reply: { account: member, activation } },
  rename: { args: [id, { username: "test-renamed" }], reply: member },
  disable: { args: [id], reply: { ...member, status: "disabled" } },
  recover: { args: [id], reply: { account: member, activation } },
  grantAdministrator: { args: [id], reply: { ...member, is_administrator: true } },
  revokeAdministrator: { args: [id], reply: member },
  reactivate: { args: [id], reply: member },
  groups: { args: [id], reply: { groups: [group] } },
  setEmail: {
    args: [id, { email: "test-member@example.test" }],
    reply: { ...member, email: "test-member@example.test" },
  },
  removeEmail: { args: [id], reply: member },
  sessions: {
    args: [id],
    reply: {
      sessions: [
        { id, client: "Chrome on Android", signed_in_at: at, last_used_at: at, current: false },
      ],
    },
  },
  revokeSession: { args: [id, id], reply: undefined },
};

const groups: Cases<GroupsApi> = {
  list: { args: [], reply: { groups: [group] } },
  create: { args: [{ name: "test-group" }], reply: group },
  members: { args: [id], reply: { members: [member] } },
  addMember: { args: [id, id], reply: undefined },
  removeMember: { args: [id, id], reply: undefined },
  rename: { args: [id, { name: "test-renamed" }], reply: group },
  remove: { args: [id], reply: undefined },
  applications: { args: [id], reply: { applications: [application] } },
};

const applications: Cases<ApplicationsApi> = {
  list: { args: [], reply: { applications: [application] } },
  register: {
    args: [{ name: "test-wiki", callbacks: application.callbacks }],
    reply: { application, client_secret: "0".repeat(64) },
  },
  edit: {
    args: [
      id,
      {
        name: "test-wiki",
        callbacks: application.callbacks,
        sign_out_addresses: application.sign_out_addresses,
      },
    ],
    reply: application,
  },
  renewSecret: { args: [id], reply: { application, client_secret: "1".repeat(64) } },
  remove: { args: [id], reply: undefined },
  groups:{ args: [id], reply: { groups: [group] } },
  allowGroup: { args: [id, id], reply: undefined },
  removeGroup: { args: [id, id], reply: undefined },
};

const audit: Cases<AuditApi> = {
  list: {
    args: [{ before: 3, operation: "sign_in" }],
    reply: {
      events: [
        {
          id: 2,
          occurred_at: at,
          operation: "sign_in",
          outcome: "success",
          reason: null,
          actor_kind: "account",
          actor_id: id,
          actor_username: "test-admin",
          target_account_id: id,
          target_username: "test-member",
          group_id: id,
          group_name: "test-group",
          group_deleted: true,
          application_id: id,
          application_name: "test-wiki",
          application_deleted: true,
          passkey_id: id,
          session_id: id,
          theme_id: id,
          theme_name: "graphite",
          theme_deleted: true,
        },
        {
          id: 1,
          occurred_at: at,
          operation: "enrollment_code_verify",
          outcome: "denied",
          reason: "wrong_code",
          actor_kind: "unauthenticated",
          actor_id: null,
          actor_username: null,
          target_account_id: null,
          target_username: null,
          group_id: null,
          group_name: null,
          group_deleted: false,
          application_id: null,
          application_name: null,
          application_deleted: false,
          passkey_id: null,
          session_id: null,
          theme_id: null,
          theme_name: null,
          theme_deleted: false,
        },
        {
          id: 0,
          occurred_at: at,
          operation: "administrator_bootstrap",
          outcome: "success",
          reason: null,
          actor_kind: "operator",
          actor_id: null,
          actor_username: null,
          target_account_id: id,
          target_username: "test-admin",
          group_id: null,
          group_name: null,
          group_deleted: false,
          application_id: null,
          application_name: null,
          application_deleted: false,
          passkey_id: null,
          session_id: null,
          theme_id: null,
          theme_name: null,
          theme_deleted: false,
        },
      ],
      next_before: null,
    },
  },
};

const themes: Cases<ThemesApi> = {
  create: {
    args: [{ name: "test-theme", copy_of: id }],
    reply: { theme_id: id, version: id },
  },
  read: {
    args: [id],
    reply: {
      theme_id: id,
      name: "test-theme",
      state: "draft",
      version: id,
      files: [{ name: "theme.css", size: 6 }],
      login_html: "<main>{{sign-in}}</main>",
      theme_css: "body{}",
      scene_js: "",
      settings: {
        name: null,
        bg: { light: "#FBF9F4", dark: null },
        ink: { light: null, dark: null },
        accent: { light: null, dark: null },
        accent_ink: { light: null, dark: null },
        field: { light: null, dark: null },
        radius: 6,
      },
    },
  },
  save: { args: [id, "theme.css", id, "body{}"], reply: { version: id, state: "draft" } },
  remove: { args: [id, "logo.png", id], reply: { version: id, state: "draft" } },
  publish: { args: [id, id], reply: undefined },
  preview: { args: [{ themeId: id, version: id }, "sign-in"], reply: undefined },
  discard: { args: [id, id], reply: undefined },
  rename: { args: [id, "test-renamed"], reply: undefined },
  destroy: { args: [id], reply: undefined },
  list: {
    args: [],
    reply: {
      themes: [{ theme_id: id, name: "graphite", state: "built_in" }],
      default_theme_id: id,
      applications: [{ client_id: id, name: "test-wiki", theme_id: null }],
    },
  },
  assignDefault: { args: [id], reply: undefined },
  assign: { args: [id, id], reply: undefined },
  clear: { args: [id], reply: undefined },
};

// `begin` and `finish` belong to the sign-in page, which the document does not cover.
const session: Cases<Omit<SessionApi, "begin" | "finish">> = {
  read: { args: [], reply: { username: "test-admin", is_administrator: true } },
  end: { args: [], reply: undefined },
};

function find(method: string, url: URL) {
  const matches = Object.entries(document.paths).filter(([template]) =>
    new RegExp(`^${template.replace(/\{\w+\}/g, "[^/]+")}$`).test(url.pathname),
  );
  const operation = matches.length === 1 ? matches[0][1][method.toLowerCase()] : undefined;
  return operation && { key: `${method.toLowerCase()} ${matches[0][0]}`, operation };
}

const success = (operation: Operation) =>
  Object.keys(operation.responses).find((status) => status.startsWith("2"))!;

const called = new Set<string>();

type Method = (...args: unknown[]) => Promise<ApiResult<unknown>>;

function contract<Api>(
  name: string,
  create: (fetcher: typeof fetch) => Api,
  cases: Cases<Omit<Api, "begin" | "finish">>,
) {
  const entries = Object.entries(cases) as [string, { args: unknown[]; reply: unknown }][];
  it.each(entries)(`${name}.%s`, async (method, { args, reply }) => {
    // `send` turns anything thrown in here into `no_answer`, so the checks come afterwards.
    let sent: { url: URL; method: string; body?: string } | undefined;
    const api = create(async (input, init) => {
      const url = new URL(String(input), "https://kauth.test");
      sent = { url, method: init!.method!, body: init!.body as string | undefined };
      const found = find(sent.method, url);
      const status = found ? Number(success(found.operation)) : 404;
      return status === 204
        ? new Response(null, { status })
        : Response.json(reply ?? {}, { status });
    });
    const result = await (api as Record<string, Method>)[method](...args);

    const found = find(sent!.method, sent!.url);
    expect(found, `${sent!.method} ${sent!.url.pathname} is not documented`).toBeDefined();
    const { key, operation } = found!;
    called.add(key);

    for (const [query, raw] of sent!.url.searchParams) {
      const parameter = operation.parameters
        ?.map((p) => follow(p as Schema) as Parameter)
        .find((p) => p.in === "query" && p.name === query);
      expect(parameter, `query ${query}`).toBeDefined();
      const schema = parameter!.schema!;
      validate(schema, follow(schema).type === "integer" ? Number(raw) : raw, query);
    }

    const request = operation.requestBody?.content["application/json"]?.schema;
    if (request) validate(request, JSON.parse(sent!.body!));
    else if (operation.requestBody?.content["application/octet-stream"]) {
      expect(args).toContain(sent!.body);
    } else expect(sent!.body).toBeUndefined();

    const response = operation.responses[success(operation)].content?.["application/json"]?.schema;
    if (response) validate(response, reply);
    else expect(reply).toBeUndefined();
    expect(result).toEqual({ ok: true, value: reply });
  });
}

describe("console clients against openapi.json", () => {
  contract("accounts", createAccountsApi, accounts);
  contract("groups", createGroupsApi, groups);
  contract("applications", createApplicationsApi, applications);
  contract("audit", createAuditApi, audit);
  contract("session", createSessionApi, session);
  contract("themes", createThemesApi, themes);

  it("calls every documented operation", () => {
    const documented = Object.entries(document.paths).flatMap(([template, operations]) =>
      Object.keys(operations).map((method) => `${method} ${template}`),
    );
    expect([...called].sort()).toEqual(documented.sort());
  });

  it("sends no query for an unfiltered first page", async () => {
    let url: unknown;
    await createAuditApi(async (input) => {
      url = input;
      return Response.json({});
    }).list({});
    expect(url).toBe("/api/v1/audit-events");
  });

  it.each(["account", "group", "application"] as const)("sends a documented %s filter", async (kind) => {
    let url: unknown;
    await createAuditApi(async (input) => {
      url = input;
      return Response.json({});
    }).list({ before: 3, operation: "sign_in", subject: { kind, id } });
    expect(url).toBe(`/api/v1/audit-events?before=3&operation=sign_in&${kind}_id=${id}`);
    const documented = document.paths["/api/v1/audit-events"].get!.parameters!;
    expect(documented.map((parameter) => parameter.name)).toContain(`${kind}_id`);
  });

  it("has the error codes of the covered pages", () => {
    const uncovered = [
      "enrollment_rejected",
      "sign_in_rejected",
      "passkey_rejected",
      "last_passkey",
    ];
    const expected = ERROR_CODES.filter((code) => !uncovered.includes(code)).sort();
    const answered = Object.values(document.components.responses).flatMap(
      (response) => response.content["application/json"].schema.properties!.error.enum,
    );
    expect([...new Set(answered)].sort()).toEqual(expected);
    const listed = document.components.schemas.ErrorResponse.properties!.error.enum!;
    expect([...listed].sort()).toEqual(expected);
  });

  it("labels every documented audit operation", () => {
    const operations = document.components.schemas.AuditOperation.enum!;
    expect(Object.keys(AUDIT_LABELS).sort()).toEqual([...operations].sort());
  });

  it("knows every place that calls the API", () => {
    expect(readdirSync(path("../src/api")).sort()).toEqual(
      ["accounts", "applications", "audit", "enrollment", "groups", "http", "passkeys", "session", "sign-out", "themes"].map(
        (name) => `${name}.ts`,
      ),
    );
    const sources = readdirSync(path("../src"), { recursive: true, encoding: "utf8" })
      .filter((file) => !file.startsWith("api/") && /\.\w+$/.test(file))
      .map((file) => `../src/${file}`);
    const pages = readdirSync(path("..")).filter((file) => file.endsWith(".html"));
    for (const file of [...sources, ...pages.map((page) => `../${page}`)]) {
      expect(read(file), file).not.toContain("/api/v1/");
    }
  });
});
