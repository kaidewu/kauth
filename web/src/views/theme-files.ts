import type { FailedFile, UploadResult } from "../theme-upload";
import { ASSET_FILE, MAX_THEME, MAX_THEME_FILE, MAX_THEME_FILES } from "../types/theme";
import type { ThemeFileResponse } from "../types/theme";

const SESSION_ENDED = "your session ended.";

const REASONS: Partial<Record<FailedFile["reason"], string>> = {
  file_too_large: "larger than 1 MB.",
  theme_too_large: "the theme would be larger than 3 MB.",
  theme_too_many_files: "the theme would have more than 20 files.",
  file_name_refused:
    "use up to 64 letters, digits, dots, dashes or underscores, starting with a letter or digit.",
  file_type_refused: "only WOFF2, PNG, JPEG, WebP and SVG, with the extension in lower case.",
  file_content_refused: "its content is not what its name says, or is not allowed.",
  theme_json_malformed: "it is not valid JSON.",
  theme_json_refused: "it has a setting or a value that is not allowed.",
  code_file: "change it in its tab.",
  not_sent: "not sent.",
  no_answer: "no answer from the server.",
  unavailable: "the service is unavailable.",
  theme_changed: "someone else changed this theme.",
  not_found: "the theme is no longer there.",
  unauthenticated: SESSION_ENDED,
  forbidden: SESSION_ENDED,
};

export const failureText = ({ name, reason }: FailedFile) =>
  `${name}: ${REASONS[reason] ?? "something went wrong."}`;

export const counted = (count: number) => `${count} ${count === 1 ? "file" : "files"}`;

const number = new Intl.NumberFormat("en-GB", { maximumFractionDigits: 1 });
// Rounded up, so that a small file does not read as nothing.
const megabytes = (bytes: number) => number.format(Math.ceil((bytes / MAX_THEME_FILE) * 10) / 10);

export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < MAX_THEME_FILE) return `${Math.floor(bytes / 1024)} KB`;
  return `${megabytes(bytes)} MB`;
}

export function quotaText(files: ThemeFileResponse[]): string {
  const bytes = files.reduce((total, file) => total + file.size, 0);
  const most = MAX_THEME / MAX_THEME_FILE;
  return `${files.length} of ${MAX_THEME_FILES} files, ${megabytes(bytes)} of ${most} MB`;
}

/** The name that `theme.json` among these files proposes. */
export async function proposedName(files: File[]): Promise<string | undefined> {
  const file = files.find((each) => each.name === "theme.json" && each.size <= MAX_THEME_FILE);
  if (!file) return undefined;
  try {
    const name = (JSON.parse(await file.text()) as { name?: unknown } | null)?.name;
    return typeof name === "string" ? name : undefined;
  } catch {
    return undefined;
  }
}

/** The files that did not go, outside the editor so that it shows even when that is closed. */
export function createUploadReport(root: Document) {
  const box = root.getElementById("upload-report") as HTMLElement;
  const title = root.getElementById("upload-report-title") as HTMLElement;
  const list = root.getElementById("upload-refused") as HTMLElement;

  return {
    clear(): void {
      box.hidden = true;
      title.textContent = "";
      list.replaceChildren();
    },
    show({ saved, failed }: UploadResult): void {
      const total = counted(saved.length + failed.length);
      title.textContent = `${saved.length} of ${total} uploaded. These were not:`;
      list.replaceChildren(
        ...failed.map((file) => {
          const item = root.createElement("li");
          item.textContent = failureText(file);
          return item;
        }),
      );
      box.hidden = false;
      box.focus();
    },
  };
}

/** The `Files` tab: what the theme has, out of how much, and the fonts and images to remove. */
export function createFileList(root: Document, remove: (name: string) => void) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const count = element("files-count");
  const list = element<HTMLUListElement>("file-list");
  const empty = element("no-files");
  const input = element<HTMLInputElement>("files-input");
  const buttons = new Map<string, HTMLButtonElement>();
  let names: string[] = [];
  let drawn = "";

  function cell(kind: string, content: string) {
    const span = root.createElement("span");
    span.className = kind;
    span.textContent = content;
    return span;
  }

  function row({ name, size }: ThemeFileResponse, readOnly: boolean) {
    const item = root.createElement("li");
    const kind = name.endsWith(".woff2") ? "Font" : "Image";
    item.append(cell("file-name", name), cell("muted", kind), cell("muted", sizeText(size)));
    if (readOnly) return item;
    const button = root.createElement("button");
    button.type = "button";
    button.textContent = "Remove";
    button.dataset.file = name;
    button.setAttribute("aria-label", `Remove ${name}`);
    button.addEventListener("click", () => remove(name));
    buttons.set(name, button);
    item.append(button);
    return item;
  }

  return {
    show(files: ThemeFileResponse[], readOnly: boolean): void {
      count.textContent = quotaText(files);
      element("add-files").hidden = readOnly;
      // Read-only, the panel holds nothing to Tab to, so it takes the focus itself.
      element("panel-3").tabIndex = readOnly ? 0 : -1;
      const assets = files
        .filter((file) => ASSET_FILE.test(file.name))
        .sort((one, other) => one.name.localeCompare(other.name));
      // A save of a code file must not redraw the rows: that would drop the focus.
      const drawing = JSON.stringify([readOnly, assets]);
      if (drawing === drawn) return;
      drawn = drawing;
      const focused = (root.activeElement as HTMLElement | null)?.dataset?.file;
      names = assets.map((file) => file.name);
      buttons.clear();
      list.replaceChildren(...assets.map((file) => row(file, readOnly)));
      list.hidden = assets.length === 0;
      empty.hidden = assets.length !== 0;
      if (focused) (buttons.get(focused) ?? input).focus();
    },
    position: (name: string) => names.indexOf(name),
    /** After a removal: the file that took its place, the one before, or the file input. */
    focusAt(index: number): void {
      (buttons.get(names[index]) ?? buttons.get(names[index - 1]) ?? input).focus();
    },
    focus(name: string): void {
      (buttons.get(name) ?? input).focus();
    },
  };
}
