import type { ThemesApi } from "./api/themes";
import { COLOURS, type ColourName } from "./preview-colours";
import type { ApiFailure } from "./types/api";
import { CODE_FILES, MAX_THEME_FILE } from "./types/theme";
import type {
  CodeFileName,
  ColourPairResponse,
  SavedThemeResponse,
  ThemeDetailResponse,
  ThemeFileResponse,
  ThemeSettingsResponse,
} from "./types/theme";

export const SETTINGS_FILE = "theme.json";
/** Every file that is saved as a text: the code, and the values of `Basics`. */
export const EDITED_FILES = [...CODE_FILES, SETTINGS_FILE] as const;
export type EditedFile = CodeFileName | typeof SETTINGS_FILE;

export const settingsKey = (name: ColourName) => (name === "accent-ink" ? "accent_ink" : name);

/** Always written the same way, so that equal values are equal texts. */
export function settingsText(settings: ThemeSettingsResponse): string {
  const tokens: Record<string, unknown> = {};
  for (const name of COLOURS) {
    const { light, dark } = settings[settingsKey(name)];
    // The server refuses `null` and an empty pair; `undefined` is left out.
    if (light || dark) tokens[name] = { light: light ?? undefined, dark: dark ?? undefined };
  }
  if (settings.radius !== null) tokens.radius = settings.radius;
  return JSON.stringify({ name: settings.name ?? undefined, tokens });
}

/** The reverse of `settingsText`; what cannot be read sets nothing. */
export function readSettings(text: string): ThemeSettingsResponse {
  let found: { name?: string; tokens?: Record<string, unknown> } = {};
  try {
    found = JSON.parse(text) ?? {};
  } catch {
    // A file that is not JSON is refused by the server anyway.
  }
  const tokens = found.tokens ?? {};
  const pair = (name: ColourName): ColourPairResponse => {
    const held = (tokens[name] ?? {}) as Partial<ColourPairResponse>;
    return { light: held.light ?? null, dark: held.dark ?? null };
  };
  return {
    name: found.name ?? null,
    bg: pair("bg"),
    ink: pair("ink"),
    accent: pair("accent"),
    accent_ink: pair("accent-ink"),
    field: pair("field"),
    radius: typeof tokens.radius === "number" ? tokens.radius : null,
  };
}

export interface FailedFile {
  name: string;
  reason: ApiFailure | "not_sent" | "code_file";
}

export interface UploadResult {
  version: string;
  state?: SavedThemeResponse["state"];
  saved: ThemeFileResponse[];
  failed: FailedFile[];
  stopped?: ApiFailure;
}

export type Texts = Record<EditedFile, string>;

/** The theme as the server has it before the first file. */
export interface UploadTarget {
  themeId: string;
  version: string;
  files: ThemeFileResponse[];
  texts: Texts;
}

// A textarea gives LF, whatever the file was stored with.
const lines = (text: string) => text.replace(/\r\n?/g, "\n");

export const textsOf = (detail: ThemeDetailResponse): Texts => ({
  "login.html": lines(detail.login_html),
  "theme.css": lines(detail.theme_css),
  "scene.js": lines(detail.scene_js),
  "theme.json": settingsText(detail.settings),
});

export const isCodeFile = (name: string): name is CodeFileName =>
  (CODE_FILES as readonly string[]).includes(name);

export const isEditedFile = (name: string): name is EditedFile =>
  (EDITED_FILES as readonly string[]).includes(name);

// A file of settings as uploaded is compared as the server will give it back.
const textOf = async (file: File & { name: EditedFile }) =>
  file.name === SETTINGS_FILE
    ? settingsText(readSettings(await file.text()))
    : lines(await file.text());

/** The files once `file` was written; an empty scene is no file. */
export function withFile(files: ThemeFileResponse[], file: ThemeFileResponse) {
  const rest = files.filter((each) => each.name !== file.name);
  return file.name === "scene.js" && file.size === 0 ? rest : [...rest, file];
}

/** Whether both lists name the same files with the same sizes, leaving out those `skip` says. */
export function sameFiles(
  one: ThemeFileResponse[],
  other: ThemeFileResponse[],
  skip: (name: string) => boolean,
): boolean {
  const key = (files: ThemeFileResponse[]) =>
    files
      .filter((file) => !skip(file.name))
      .map((file) => `${file.name}/${file.size}`)
      .sort()
      .join();
  return key(one) === key(other);
}

/** A refusal of this one file: the theme is as it was, and the next one can go. */
const REFUSALS: ApiFailure[] = [
  "file_too_large",
  "theme_too_large",
  "theme_too_many_files",
  "file_name_refused",
  "file_type_refused",
  "file_content_refused",
  "theme_json_malformed",
  "theme_json_refused",
];

type Sent = { ok: true; version: string; state: SavedThemeResponse["state"] } | { ok: false; error: ApiFailure };

/** One file, sent again once when there is no answer and nothing was written. */
async function sendFile(api: ThemesApi, theme: UploadTarget, file: File): Promise<Sent> {
  const { themeId, version } = theme;
  for (let resent = false; ; resent = true) {
    const answer = await api.save(themeId, file.name, version, file);
    if (answer.ok) return { ok: true, ...answer.value };
    // A refused second send may mean that the first one arrived late.
    const late = resent && answer.error === "theme_changed";
    if (answer.error !== "no_answer" && !late) return { ok: false, error: answer.error };
    const read = await api.read(themeId);
    if (!read.ok) return { ok: false, error: read.error };
    if (read.value.version === version) {
      if (resent) return { ok: false, error: "no_answer" };
      continue;
    }
    // Arrived only if this file is all that differs: anything else is someone else's writing.
    const texts = textsOf(read.value);
    const code = isEditedFile(file.name) ? file.name : undefined;
    const sent = code ? await textOf(file as File & { name: EditedFile }) : "";
    const landed =
      sameFiles(withFile(theme.files, file), read.value.files, () => false) &&
      EDITED_FILES.every(
        (each) => bare(texts[each]) === bare(each === code ? sent : theme.texts[each]),
      );
    return landed
      ? // Files go only to an own theme, which is never built in.
        { ok: true, version: read.value.version, state: read.value.state as SavedThemeResponse["state"] }
      : { ok: false, error: "theme_changed" };
  }
}

// `Blob.text()` drops the mark that the server keeps.
const bare = (text: string) => text.replace(/^\uFEFF/, "");

/** One file at a time, each on the version the last one made. */
export async function uploadFiles(
  api: ThemesApi,
  theme: UploadTarget,
  files: File[],
  progress: (done: number) => void,
): Promise<UploadResult> {
  let known = theme;
  const result: UploadResult = { version: theme.version, saved: [], failed: [] };
  for (const [index, file] of files.entries()) {
    const { name, size } = file;
    if (result.stopped) {
      result.failed.push({ name, reason: "not_sent" });
      continue;
    }
    progress(index);
    if (size > MAX_THEME_FILE) {
      result.failed.push({ name, reason: "file_too_large" });
      continue;
    }
    const sent = await sendFile(api, known, file);
    if (!sent.ok) {
      result.failed.push({ name, reason: sent.error });
      if (!REFUSALS.includes(sent.error)) result.stopped = sent.error;
      continue;
    }
    result.version = sent.version;
    result.state = sent.state;
    result.saved.push({ name, size });
    const texts = isEditedFile(name)
      ? { ...known.texts, [name]: await textOf(file as File & { name: EditedFile }) }
      : known.texts;
    known = { ...known, version: sent.version, files: withFile(known.files, { name, size }), texts };
  }
  return result;
}
