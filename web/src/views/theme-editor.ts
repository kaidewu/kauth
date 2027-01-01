import type {
  ActionOutcome,
  createThemeEditorFlow,
  OpenTheme,
  SaveState,
  UploadProgress,
} from "../theme-editor-flow";
import type { Resolved } from "../preview-colours";
import { readSettings, SETTINGS_FILE, type EditedFile } from "../theme-upload";
import { CODE_FILES } from "../types/theme";
import type {
  CodeFileName,
  ThemeFaultResponse,
  ThemeFileResponse,
  ThemeOverviewResponse,
} from "../types/theme";
import { createDeleteDialog } from "./delete-dialog";
import { createThemeBasicsView } from "./theme-basics";
import { counted, createFileList, createUploadReport, proposedName } from "./theme-files";
import { keptBy, STATE_LABELS } from "./themes";

const UNAVAILABLE = "The service is unavailable.";
const BUSY = "Wait for the current upload to finish.";

const NOT_SAVED: Partial<Record<string, string>> = {
  file_too_large: "A file is larger than 1 MB.",
  theme_too_large: "The theme would be larger than 3 MB.",
  invalid_request: "The server refused the text.",
  file_content_refused: "The server refused the text.",
  theme_json_malformed: "The server refused the values.",
  theme_json_refused: "The server refused the values.",
  theme_too_many_files: "The theme would have more than 20 files.",
  unavailable: UNAVAILABLE,
  no_answer: "No answer from the server.",
};

export function saveText(state: SaveState): string {
  switch (state.name) {
    case "saved":
      return "All changes saved";
    case "unsaved":
      return "Unsaved changes";
    case "saving":
      return "Saving";
    case "conflict":
      return "Not saved. Someone else changed this theme.";
    case "deleted":
      return "Not saved. This theme was deleted. Copy what you need.";
    case "session_ended":
      return "Not saved. Your session ended. Copy your text before you sign in again.";
    case "not_saved":
      return `Not saved. ${NOT_SAVED[state.error] ?? "Something went wrong."}`;
  }
}

/** Which ways out of a save that did not happen are offered. */
export function saveActions(state: SaveState) {
  const rejected =
    state.name === "not_saved" &&
    [
      "file_too_large",
      "theme_too_large",
      "theme_too_many_files",
      "file_content_refused",
      "theme_json_malformed",
      "theme_json_refused",
      "invalid_request",
    ].includes(state.error);
  return {
    saveMine: state.name === "conflict",
    loadSaved: state.name === "conflict" || rejected,
    tryAgain: state.name === "not_saved" && !rejected,
    close: state.name === "deleted",
  };
}

const MARK = "{{sign-in}}";

const FAULTS: Record<ThemeFaultResponse["fault"], (detail: string) => string> = {
  mark_missing: () => `has no ${MARK} mark`,
  mark_repeated: () => `has the ${MARK} mark more than once`,
  mark_misplaced: () => `has the ${MARK} mark where the form cannot go`,
  element: (detail) => `has an element that is not allowed there: ${detail}`,
  attribute: (detail) => `has an attribute that is not allowed: ${detail}`,
  identifier: (detail) => `has an id that cannot be used: ${detail}`,
  malformed: () => "is not well formed",
  too_deep: () => "nests elements too deeply",
  too_many_images: () => "has more than 200 images",
  other_site: () => "names another site",
  data_address: () => "uses a data: address",
  import: () => "uses @import",
  missing_file: (detail) => `names ${detail}, which the theme does not have`,
};

export function faultText({ file, line, fault, detail }: ThemeFaultResponse): string {
  return `${file}, line ${line}: ${FAULTS[fault](detail ?? "")}.`;
}

const OUTCOMES: Partial<Record<ActionOutcome, string>> = {
  unsaved: "Not done. Save or drop your changes first.",
  theme_changed: "Someone else changed this theme.",
  not_found: "That theme is no longer there.",
  no_answer: "The outcome is unknown. Check the theme before trying again.",
  unavailable: UNAVAILABLE,
  theme_name_taken: "That name is taken.",
  theme_limit_reached: "There are already 20 themes of your own.",
  invalid_request: "Use 3 to 64 letters, digits, dots, dashes or underscores.",
  theme_too_large: "The theme is too large.",
  theme_in_use: "Something uses this theme, so it was not deleted.",
  theme_built_in: "Built-in themes cannot be renamed or deleted.",
};

/** Empty when the page already says it: the faults, or the leaving of the page. */
export function outcomeText(outcome: ActionOutcome): string {
  const silent = ["done", "ignored", "theme_faulty", "unauthenticated", "forbidden"];
  if (silent.includes(outcome)) return "";
  return OUTCOMES[outcome] ?? "That did not work. Try again.";
}

export function nextTab(key: string, index: number, count: number): number | undefined {
  if (key === "ArrowRight") return (index + 1) % count;
  if (key === "ArrowLeft") return (index - 1 + count) % count;
  if (key === "Home") return 0;
  return key === "End" ? count - 1 : undefined;
}

/** Where line `line` (from 1) starts and ends; a line past the end is the last one. */
export function lineRange(text: string, line: number): { start: number; end: number; row: number } {
  const lines = text.split("\n");
  const row = Math.min(Math.max(line, 1), lines.length) - 1;
  const start = lines.slice(0, row).reduce((total, each) => total + each.length + 1, 0);
  return { start, end: start + lines[row].length, row };
}

export type EditorActions = Pick<
  ReturnType<typeof createThemeEditorFlow>,
  | "open"
  | "edit"
  | "publish"
  | "discard"
  | "rename"
  | "refreshName"
  | "destroy"
  | "create"
  | "upload"
  | "addFiles"
  | "removeFile"
  | "saveMine"
  | "loadSaved"
> & { abandon(): void; flush(): Promise<boolean>; unsaved(): boolean };

export interface EditorPage {
  /** Marks the chosen plate. */
  choose(themeId?: string): void;
  themeIds(): string[];
  /** What is unsaved may have changed. */
  changed(): void;
}

export function createThemeEditorView(root: Document, page: EditorPage) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const button = (id: string) => element<HTMLButtonElement>(id);
  const section = element("editor");
  const title = element("theme-title");
  const outcomeLine = element("theme-outcome");
  const faultBox = element("faults");
  const faultList = element("fault-list");
  const saveLine = element("save-line");
  const saveFailure = element("save-failure");
  const saveRecovery = element("save-recovery");
  const status = element("status");
  let failedSave = false;
  // `Basics`, one for each code file, then `Files`.
  const FIRST_CODE_TAB = 1;
  const FILES_TAB = FIRST_CODE_TAB + CODE_FILES.length;
  const ids = ["basics", ...[...CODE_FILES, "Files"].map((_, index) => String(index))];
  const tabs = ids.map((id) => button(`tab-${id}`));
  const panels = ids.map((id) => element(`panel-${id}`));
  const areas = CODE_FILES.map((_, index) => element<HTMLTextAreaElement>(`code-${index}`));
  const duplicateDialog = element<HTMLDialogElement>("duplicate-dialog");
  const duplicateName = element<HTMLInputElement>("duplicate-name");
  const duplicateError = element("duplicate-error");
  const duplicateSubmit = button("duplicate-submit");
  const confirmDialog = element<HTMLDialogElement>("confirm-dialog");
  const uploadDialog = element<HTMLDialogElement>("upload-dialog");
  const uploadInput = element<HTMLInputElement>("upload-files");
  const uploadName = element<HTMLInputElement>("upload-name");
  const uploadError = element("upload-error");
  const filesInput = element<HTMLInputElement>("files-input");
  const renameDialog = element<HTMLDialogElement>("rename-dialog");
  const renameName = element<HTMLInputElement>("rename-name");
  const renameError = element("rename-error");
  const renameSubmit = button("rename-submit");
  const renameButton = button("theme-rename");
  const deleteButton = button("theme-delete");
  const deleteDialog = createDeleteDialog(root);
  const usesLine = element("theme-uses");
  let overview: ThemeOverviewResponse | undefined;
  const uploadReport = createUploadReport(root);
  const fileList = createFileList(root, (name) => void removeFile(name));
  // Says the count only to the eye, so that just the start of a transfer is announced.
  const counter = root.createElement("span");
  counter.setAttribute("aria-hidden", "true");
  let progressLine: HTMLElement | undefined;
  let typedName = false;
  let picks = 0;
  let current: OpenTheme | undefined;
  let actions: EditorActions;
  const basics = createThemeBasicsView(root, (text) => actions.edit(SETTINGS_FILE, text));

  function select(index: number): void {
    tabs.forEach((tab, each) => {
      tab.setAttribute("aria-selected", String(each === index));
      tab.tabIndex = each === index ? 0 : -1;
      panels[each].hidden = each !== index;
    });
  }

  function report(message: string, failed = false): void {
    // A closed editor is not on screen, so its line would be neither seen nor heard.
    const line = failed && message && !current ? status : outcomeLine;
    line.textContent = message;
    line.dataset.state = failed ? "failed" : "done";
  }

  const reportFailure = (outcome: ActionOutcome) => report(outcomeText(outcome), true);

  /** A read changes nothing, so no answer leaves nothing unknown. */
  const reportRead = (outcome: ActionOutcome) =>
    outcome === "no_answer"
      ? report("The theme could not be read. No answer from the server.", true)
      : reportFailure(outcome);

  function confirm(heading: string, note: string, yes: string): Promise<boolean> {
    element("confirm-title").textContent = heading;
    element("confirm-note").textContent = note;
    element("confirm-yes").textContent = yes;
    // Esc keeps the value of the last answer.
    confirmDialog.returnValue = "";
    confirmDialog.showModal();
    return new Promise((resolve) =>
      confirmDialog.addEventListener("close", () => resolve(confirmDialog.returnValue === "yes"), {
        once: true,
      }),
    );
  }

  const confirmDrop = (yes: string) =>
    confirm(`${yes}?`, "What you changed here and did not save is lost.", yes);

  /** After an action whose button may be gone with what it acted on. */
  function keepFocus(): void {
    const at = root.activeElement as HTMLElement | null;
    if (!current) status.focus();
    else if (!at || at === root.body || at.hidden) title.focus();
  }

  async function open(themeId: string): Promise<void> {
    report("");
    // Only what the editor wrote: the status is shared with the list.
    if (status.dataset.state === "failed" || status.dataset.state === "done") {
      status.textContent = "";
      delete status.dataset.state;
    }
    let outcome = await actions.open(themeId);
    if (outcome === "unsaved") {
      if (!(await confirmDrop("Leave without saving"))) return reportFailure(outcome);
      actions.abandon();
      outcome = await actions.open(themeId);
    }
    reportRead(outcome);
    // The editor is below every plate.
    if (outcome === "done") title.focus();
  }

  async function publish(): Promise<void> {
    report("Publishing.");
    const outcome = await actions.publish();
    if (outcome === "done") report("Published. Applications get it on their next load.");
    else reportFailure(outcome);
    if (outcome !== "theme_faulty") keepFocus();
  }

  async function discard(): Promise<void> {
    const theme = current;
    if (!theme) return;
    const sure = await confirm(
      `Discard the draft of ${theme.name}?`,
      "The published version stays, and the changes since then are lost.",
      "Discard draft",
    );
    if (!sure) return;
    const outcome = await actions.discard();
    if (outcome === "done") report(current ? "Draft discarded." : "");
    else reportFailure(outcome);
    // Someone else may have taken the published version: then the theme went too.
    if (outcome === "done" && !current) sayDeleted();
    keepFocus();
  }

  function sayDeleted(): void {
    status.textContent = "Theme deleted.";
    status.dataset.state = "done";
  }

  /** Delete is offered only when the server would do it; otherwise the line says why not. */
  function applyUses(): void {
    const own = current !== undefined && current.state !== "built_in";
    const kept = !own
      ? ""
      : overview
        ? keptBy(overview, current!.themeId)
        : "The uses of this theme could not be read, so it cannot be deleted now.";
    const focused = root.activeElement === deleteButton;
    deleteButton.hidden = !own || kept !== "";
    usesLine.hidden = kept === "";
    usesLine.textContent = kept;
    if (focused && deleteButton.hidden) title.focus();
  }

  function clearRename(): void {
    renameError.textContent = "";
    renameName.removeAttribute("aria-invalid");
  }

  async function openRename(): Promise<void> {
    // Someone else may have renamed it since it was opened.
    if (!(await actions.refreshName()) || !current) return;
    renameName.value = current.name;
    clearRename();
    renameDialog.showModal();
    renameName.select();
  }

  async function rename(): Promise<void> {
    if (!current || renameSubmit.disabled) return;
    clearRename();
    // As the server keeps it: the same name changes nothing.
    if (renameName.value.trim().toLowerCase() === current.name) return renameDialog.close();
    // It waits behind an upload, and says so.
    renameSubmit.disabled = true;
    renameSubmit.textContent = "Renaming";
    const outcome = await actions.rename(renameName.value);
    renameSubmit.disabled = false;
    renameSubmit.textContent = "Rename";
    if (outcome === "done") {
      renameDialog.close();
      report("Renamed.");
      return title.focus();
    }
    if (!renameDialog.open) return reportFailure(outcome);
    renameError.textContent = outcomeText(outcome);
    // Marked before the focus, so that the field is announced as invalid.
    if (outcome === "theme_name_taken" || outcome === "invalid_request") {
      renameName.setAttribute("aria-invalid", "true");
    }
    // Disabling the submit button dropped the focus.
    renameName.focus();
  }

  async function openDelete(): Promise<void> {
    if (!(await actions.refreshName()) || !current || deleteButton.hidden) return;
    const published = current.state === "draft" ? "" : "published version, its ";
    deleteDialog.open({
      name: current.name,
      note: `Its ${published}draft and its files are deleted. This cannot be undone.`,
    });
  }

  async function destroy(): Promise<void> {
    deleteButton.disabled = true;
    report("Deleting.");
    const outcome = await actions.destroy();
    deleteButton.disabled = false;
    if (outcome === "done") {
      sayDeleted();
      return status.focus();
    }
    reportFailure(outcome);
    keepFocus();
  }

  function clearRefusal(): void {
    duplicateError.textContent = "";
    duplicateName.removeAttribute("aria-invalid");
  }

  async function duplicate(): Promise<void> {
    const theme = current;
    if (!theme) return;
    duplicateSubmit.disabled = true;
    clearRefusal();
    const outcome = await actions.create(duplicateName.value, theme.themeId, page.themeIds());
    duplicateSubmit.disabled = false;
    if (outcome !== "done") {
      if (!duplicateDialog.open) return reportFailure(outcome);
      // Only another creation on its way is left unanswered.
      duplicateError.textContent = outcome === "ignored" ? BUSY : outcomeText(outcome);
      if (duplicateError.textContent) duplicateName.setAttribute("aria-invalid", "true");
      // Disabling the submit button dropped the focus.
      duplicateName.focus();
      return;
    }
    duplicateDialog.close();
    report("Duplicated.");
    title.focus();
  }

  async function loadSaved(): Promise<void> {
    if (!(await confirmDrop("Load the saved one"))) return;
    reportRead(await actions.loadSaved());
    keepFocus();
  }

  async function close(): Promise<void> {
    if (!(await confirmDrop("Close without saving"))) return;
    actions.abandon();
    status.textContent = "Closed without saving.";
    status.dataset.state = "done";
    keepFocus();
  }

  function openUpload(): void {
    uploadInput.value = "";
    uploadName.value = "";
    typedName = false;
    picks += 1;
    uploadError.textContent = "";
    uploadName.removeAttribute("aria-invalid");
    uploadDialog.showModal();
  }

  async function propose(): Promise<void> {
    const pick = ++picks;
    const name = await proposedName([...(uploadInput.files ?? [])]);
    if (pick === picks && !typedName) uploadName.value = name ?? "";
  }

  async function upload(): Promise<void> {
    const files = [...(uploadInput.files ?? [])];
    uploadError.textContent = "";
    uploadName.removeAttribute("aria-invalid");
    const { outcome, result } = await actions.upload(
      uploadName.value,
      files,
      page.themeIds(),
      () => {
        uploadDialog.close();
        uploadReport.clear();
      },
    );
    if (!result) {
      if (outcome === "ignored") {
        uploadError.textContent = BUSY;
        return;
      }
      if (!uploadDialog.open) return reportFailure(outcome);
      uploadError.textContent = outcomeText(outcome);
      // Other refusals are not the fault of the name.
      if (outcome === "theme_name_taken" || outcome === "invalid_request") {
        uploadName.setAttribute("aria-invalid", "true");
      }
      uploadName.focus();
      return;
    }
    const all = result.failed.length === 0;
    if (outcome !== "done") {
      const share = all ? "" : `${result.saved.length} of `;
      status.textContent = `Draft created with ${share}${counted(files.length)}. It could not be opened.`;
      status.dataset.state = "failed";
      if (all) status.focus();
    } else if (all) {
      report(`Draft created with ${counted(files.length)}.`);
      title.focus();
    }
    if (!all) uploadReport.show(result);
  }

  async function addFiles(): Promise<void> {
    const files = [...(filesInput.files ?? [])];
    // So that choosing the same file again is a change.
    filesInput.value = "";
    if (!files.length) return;
    uploadReport.clear();
    report("");
    const { outcome, result } = await actions.addFiles(files);
    if (!result) return reportFailure(outcome);
    if (result.failed.length) uploadReport.show(result);
    else report(`Added ${counted(result.saved.length)}.`);
  }

  async function removeFile(name: string): Promise<void> {
    const index = fileList.position(name);
    const sure = await confirm(
      `Remove ${name}?`,
      "Publishing stops if login.html or theme.css still names it.",
      "Remove",
    );
    if (!sure) return;
    report("Removing.");
    const outcome = await actions.removeFile(name);
    if (outcome === "done") {
      report(`Removed ${name}.`);
      fileList.focusAt(index);
    } else {
      reportFailure(outcome);
      keepFocus();
    }
  }

  function goTo({ file, line }: ThemeFaultResponse): void {
    const index = CODE_FILES.indexOf(file as CodeFileName);
    const area = areas[index];
    // An SVG has no text box: its row is in `Files`.
    if (!area) {
      select(FILES_TAB);
      return fileList.focus(file);
    }
    select(FIRST_CODE_TAB + index);
    const { start, end, row } = lineRange(area.value, line);
    area.focus();
    area.setSelectionRange(start, end);
    // A selection made by script is not scrolled to.
    const height = parseFloat(getComputedStyle(area).lineHeight) || 0;
    area.scrollTop = Math.max(0, row - 2) * height;
    area.scrollLeft = 0;
  }

  select(0);
  tabs.forEach((tab, index) => {
    tab.addEventListener("click", () => select(index));
    tab.addEventListener("keydown", (event) => {
      const next = nextTab(event.key, index, tabs.length);
      // With a modifier the key is the browser's, such as Alt and an arrow for Back.
      if (next === undefined || event.altKey || event.ctrlKey || event.metaKey) return;
      event.preventDefault();
      select(next);
      tabs[next].focus();
    });
  });
  areas.forEach((area, index) =>
    area.addEventListener("input", () => actions.edit(CODE_FILES[index], area.value)),
  );
  button("upload").addEventListener("click", openUpload);
  button("upload-cancel").addEventListener("click", () => uploadDialog.close());
  element("upload-form").addEventListener("submit", (event) => {
    event.preventDefault();
    void upload();
  });
  uploadInput.addEventListener("change", () => void propose());
  uploadName.addEventListener("input", () => (typedName = uploadName.value !== ""));
  filesInput.addEventListener("change", () => void addFiles());
  button("publish").addEventListener("click", () => void publish());
  button("discard").addEventListener("click", () => void discard());
  button("duplicate").addEventListener("click", () => {
    duplicateName.value = "";
    clearRefusal();
    duplicateDialog.showModal();
  });
  renameButton.addEventListener("click", () => void openRename());
  button("rename-cancel").addEventListener("click", () => renameDialog.close());
  element("rename-form").addEventListener("submit", (event) => {
    event.preventDefault();
    void rename();
  });
  deleteButton.addEventListener("click", () => void openDelete());
  deleteDialog.onConfirm(() => void destroy());
  button("duplicate-cancel").addEventListener("click", () => duplicateDialog.close());
  element("duplicate-form").addEventListener("submit", (event) => {
    event.preventDefault();
    void duplicate();
  });
  button("save-mine").addEventListener("click", async () => {
    // Its only request with no answer is a read; a save that fails is "unsaved".
    reportRead(await actions.saveMine());
    keepFocus();
  });
  button("load-saved").addEventListener("click", () => void loadSaved());
  button("try-again").addEventListener("click", async () => {
    // So that the same failure is announced again for a retry that was asked for.
    saveFailure.textContent = "";
    await actions.flush();
    keepFocus();
  });
  button("close-theme").addEventListener("click", () => void close());

  function showSave(state: SaveState): void {
    const message = saveText(state);
    saveLine.textContent = message;
    saveLine.dataset.state = state.name;
    // Only failures and the recovery from one are announced; each autosave would be noise.
    // A failure stays through the next try, so that the same one is not announced again.
    if (state.name === "saved") {
      saveFailure.textContent = "";
      if (failedSave) saveRecovery.textContent = message;
      failedSave = false;
    } else if (state.name !== "unsaved" && state.name !== "saving") {
      if (saveFailure.textContent !== message) saveFailure.textContent = message;
      saveRecovery.textContent = "";
      failedSave = true;
    }
    const offered = saveActions(state);
    button("save-mine").hidden = !offered.saveMine;
    button("load-saved").hidden = !offered.loadSaved;
    button("try-again").hidden = !offered.tryAgain;
    button("close-theme").hidden = !offered.close;
    page.changed();
  }

  return {
    bind(bound: EditorActions): void {
      actions = bound;
    },
    open,
    goTo,
    showSave,
    showUses(listed?: ThemeOverviewResponse): void {
      overview = listed;
      applyUses();
    },
    showFiles(files: ThemeFileResponse[]): void {
      fileList.show(files, current?.state === "built_in");
    },
    showProgress(progress?: UploadProgress): void {
      page.changed();
      if (!progress) {
        progressLine?.replaceChildren();
        progressLine = undefined;
        return;
      }
      const { done, total, adding } = progress;
      counter.textContent = `${Math.min(done + 1, total)} of ${total}.`;
      const line = adding ? outcomeLine : status;
      if (progressLine === line) return;
      progressLine = line;
      delete line.dataset.state;
      line.replaceChildren("Uploading ", counter);
    },
    /** Before signing out: `false` to stay. */
    async leaving(): Promise<boolean> {
      if (!actions.unsaved() || (await actions.flush())) return true;
      if (!(await confirmDrop("Sign out without saving"))) return false;
      actions.abandon();
      return true;
    },
    showTheme(theme?: OpenTheme): void {
      const another = theme?.themeId !== current?.themeId;
      // What a dialog asks is about the theme that was there.
      if (current && another) {
        duplicateDialog.close();
        confirmDialog.close();
        renameDialog.close();
        deleteDialog.close();
      }
      current = theme;
      section.hidden = !theme;
      page.choose(theme?.themeId);
      if (!theme) for (const area of areas) area.value = "";
      if (another) {
        basics.clear();
        select(0);
        report("");
        uploadReport.clear();
        saveFailure.textContent = "";
        saveRecovery.textContent = "";
        failedSave = false;
      }
      page.changed();
      applyUses();
      if (!theme) return;
      const builtIn = theme.state === "built_in";
      title.textContent = theme.name;
      element("theme-state").textContent = STATE_LABELS[theme.state];
      button("publish").hidden = builtIn;
      // A theme never published has `Delete` instead, which asks for its name.
      button("discard").hidden = theme.state !== "changed";
      renameButton.hidden = builtIn;
      element("built-in-note").hidden = !builtIn;
      saveLine.hidden = builtIn;
      for (const area of areas) area.readOnly = builtIn;
    },
    resolved: (found?: Resolved) => basics.resolved(found),
    setText(file: EditedFile, text: string): void {
      if (file === SETTINGS_FILE) {
        return basics.show(readSettings(text), current?.state === "built_in");
      }
      const area = areas[CODE_FILES.indexOf(file)];
      if (area.value === text) return;
      area.value = text;
      area.setSelectionRange(0, 0);
      area.scrollTop = 0;
      area.scrollLeft = 0;
    },
    showFaults(faults: ThemeFaultResponse[]): void {
      faultList.replaceChildren(
        ...faults.map((fault) => {
          const item = root.createElement("li");
          const go = root.createElement("button");
          go.type = "button";
          go.textContent = faultText(fault);
          go.addEventListener("click", () => goTo(fault));
          item.append(go);
          return item;
        }),
      );
      faultBox.hidden = faults.length === 0;
      if (faults.length) {
        report("");
        faultBox.focus();
      }
    },
  };
}
