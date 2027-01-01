export interface ThemeResponse {
  theme_id: string;
  name: string;
  /** `changed` is published with a draft over it. */
  state: "built_in" | "draft" | "published" | "changed";
}

export interface ThemeAssignmentResponse {
  client_id: string;
  name: string;
  /** `null` means the default. */
  theme_id: string | null;
}

export interface ThemeOverviewResponse {
  themes: ThemeResponse[];
  default_theme_id: string;
  applications: ThemeAssignmentResponse[];
}

export interface AssignThemeRequest {
  theme_id: string;
}

export const CODE_FILES = ["login.html", "theme.css", "scene.js"] as const;

export type CodeFileName = (typeof CODE_FILES)[number];

/** The files that can be removed: fonts and images. */
export const ASSET_FILE = /\.(woff2|png|jpe?g|webp|svg)$/;

export const MAX_THEME_FILE = 1024 * 1024;
export const MAX_THEME = 3 * MAX_THEME_FILE;
export const MAX_THEME_FILES = 20;

export interface RenameThemeRequest {
  name: string;
}

export interface CreateThemeRequest {
  name: string;
  /** Without it, the draft has no files. */
  copy_of?: string;
}

export interface ThemeDraftResponse {
  theme_id: string;
  version: string;
}

export interface SavedThemeResponse {
  version: string;
  /** `published` only when a removal found nothing to remove. */
  state: "draft" | "published" | "changed";
}

export interface ThemeFileResponse {
  name: string;
  size: number;
}

export interface ColourPairResponse {
  light: string | null;
  dark: string | null;
}

/** The values of `theme.json`, each `null` when unset. */
export interface ThemeSettingsResponse {
  name: string | null;
  bg: ColourPairResponse;
  ink: ColourPairResponse;
  accent: ColourPairResponse;
  accent_ink: ColourPairResponse;
  field: ColourPairResponse;
  radius: number | null;
}

export interface ThemeDetailResponse {
  theme_id: string;
  name: string;
  state: ThemeResponse["state"];
  /** What the next change sends as `base`. */
  version: string;
  files: ThemeFileResponse[];
  login_html: string;
  theme_css: string;
  scene_js: string;
  settings: ThemeSettingsResponse;
}

export interface ThemeFaultResponse {
  /** A code file or an SVG. */
  file: string;
  line: number;
  fault:
    | "mark_missing"
    | "mark_repeated"
    | "mark_misplaced"
    | "element"
    | "attribute"
    | "identifier"
    | "malformed"
    | "too_deep"
    | "too_many_images"
    | "other_site"
    | "data_address"
    | "import"
    | "missing_file";
  detail: string | null;
}
