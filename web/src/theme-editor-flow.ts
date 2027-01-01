import type { PreviewTarget, ThemesApi } from "./api/themes";
import {
  EDITED_FILES,
  isEditedFile,
  sameFiles,
  settingsText,
  readSettings,
  textsOf,
  uploadFiles,
  withFile,
} from "./theme-upload";
import type { EditedFile, Texts, UploadResult, UploadTarget } from "./theme-upload";
import type { ApiFailure } from "./types/api";
import { MAX_THEME_FILE } from "./types/theme";
import type {
  CreateThemeRequest,
  SavedThemeResponse,
  ThemeDetailResponse,
  ThemeFaultResponse,
  ThemeFileResponse,
} from "./types/theme";

export const SAVE_DELAY_MS = 1000;
export { MAX_THEME_FILE };

export type SaveState =
  | { name: "saved" | "unsaved" | "saving" | "conflict" | "deleted" | "session_ended" }
  | { name: "not_saved"; error: ApiFailure };

export type ActionOutcome = "done" | "unsaved" | "ignored" | ApiFailure;

export interface UploadOutcome {
  outcome: ActionOutcome;
  /** Absent when nothing was tried. */
  result?: UploadResult;
}

export interface UploadProgress {
  done: number;
  total: number;
  /** Into the open theme, not into a new one. */
  adding: boolean;
}

export interface OpenTheme {
  themeId: string;
  name: string;
  state: ThemeDetailResponse["state"];
}

export interface ThemeEditorDependencies {
  api: ThemesApi;
  navigate(path: "/"): void;
  /** A theme appeared, went or changed its state: the list is out of date. */
  themesChanged(): void;
  view: {
    /** `undefined` closes the editor. */
    showTheme(theme?: OpenTheme): void;
    /** Only for a text that differs, so that undo and cursor survive. */
    setText(file: EditedFile, text: string): void;
    showSave(state: SaveState): void;
    showFaults(faults: ThemeFaultResponse[]): void;
    /** All files of the open theme. */
    showFiles(files: ThemeFileResponse[]): void;
    /** `undefined` when the transfer is over; `unsaved` changed both times. */
    showProgress(progress?: UploadProgress): void;
    /** The version the editor reads now; `undefined` without an open theme. */
    showPreview(target?: PreviewTarget): void;
  };
}

interface Editing extends OpenTheme {
  version: string;
  files: ThemeFileResponse[];
  text: Texts;
  /** What the server has at `version`, as far as this page knows. */
  saved: Texts;
  stopped?: "conflict" | "deleted" | "session_ended";
  /** Sent without an answer that says whether it was written. */
  unconfirmed?: { file: EditedFile; text: string };
}

const refused = (error: ApiFailure) => error === "unauthenticated" || error === "forbidden";
/** The server says that this text cannot be written; the other files still can. */
const rejectsText = (error: ApiFailure) =>
  error === "file_too_large" ||
  error === "theme_too_large" ||
  error === "theme_too_many_files" ||
  error === "file_content_refused" ||
  error === "theme_json_malformed" ||
  error === "theme_json_refused" ||
  error === "invalid_request";
const unknownOutcome = (error: ApiFailure) =>
  error === "no_answer" || error === "internal" || error === "unavailable";

export function createThemeEditorFlow(dependencies: ThemeEditorDependencies) {
  const { api, navigate, themesChanged, view } = dependencies;
  let editing: Editing | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let tail: Promise<unknown> = Promise.resolve();
  let discarding = false;
  let creating = false;
  let sending = false;
  // Files on their way, with or without a theme in the editor. Not part of `isUnsaved`:
  // saving cannot end it, so `flush` would never return.
  let transfers = 0;
  let hiddenTheme: string | undefined;
  // Answers for a theme that is no longer in the editor are dropped.
  let visit = 0;

  function showPreview(): void {
    view.showPreview(editing && { themeId: editing.themeId, version: editing.version });
  }

  /** One request at a time, in the order asked for. */
  function queue<T>(operation: () => Promise<T>): Promise<T> {
    const result = tail.then(operation).finally(showPreview);
    tail = result.catch(() => undefined);
    return result;
  }

  const dirtyFiles = (theme: Editing) =>
    EDITED_FILES.filter((file) => theme.text[file] !== theme.saved[file]);
  const isUnsaved = (theme: Editing) =>
    theme.stopped === "deleted" ||
    // A text typed back to what was saved still differs from what is on its way.
    sending ||
    theme.unconfirmed !== undefined ||
    dirtyFiles(theme).length > 0;
  const typed = () => editing !== undefined && isUnsaved(editing);
  const unsaved = () => transfers > 0 || typed();

  function cancelTimer(): void {
    clearTimeout(timer);
    timer = undefined;
  }

  function schedule(): void {
    cancelTimer();
    timer = setTimeout(() => void queue(autosave), SAVE_DELAY_MS);
  }

  function showSaveLine(theme: Editing): void {
    const open = sending ? "saving" : isUnsaved(theme) ? "unsaved" : "saved";
    view.showSave({ name: theme.stopped ?? open });
  }

  function showTheme({ themeId, name, state }: Editing): void {
    view.showTheme({ themeId, name, state });
  }

  function setState(theme: Editing, state: OpenTheme["state"]): void {
    if (theme.state === state) return;
    theme.state = state;
    showTheme(theme);
    themesChanged();
  }

  function close(): void {
    visit += 1;
    cancelTimer();
    editing = undefined;
    view.showFaults([]);
    view.showTheme();
    showPreview();
  }

  function stop(theme: Editing, reason: NonNullable<Editing["stopped"]>): void {
    cancelTimer();
    theme.stopped = reason;
    showSaveLine(theme);
    if (reason === "deleted") themesChanged();
  }

  /** 401 or 403: unsaved text stays on screen; without it, the page is left. */
  function sessionEnded(): void {
    if (editing && isUnsaved(editing)) return stop(editing, "session_ended");
    close();
    navigate("/");
  }

  /** What a failed request means for the open theme. */
  function fail(theme: Editing, error: ApiFailure): void {
    if (refused(error)) return sessionEnded();
    if (error === "not_found") return stop(theme, "deleted");
    if (error === "theme_changed") return stop(theme, "conflict");
    // A failed read does not undo a conflict, and the page offers the way out of it.
    if (theme.stopped) return showSaveLine(theme);
    view.showSave({ name: "not_saved", error });
  }

  function load(detail: ThemeDetailResponse): void {
    const text = textsOf(detail);
    const same = editing?.themeId === detail.theme_id ? editing : undefined;
    const changed = EDITED_FILES.filter((file) => same?.text[file] !== text[file]);
    cancelTimer();
    editing = {
      themeId: detail.theme_id,
      name: detail.name,
      state: detail.state,
      version: detail.version,
      files: detail.files,
      text,
      saved: { ...text },
    };
    if (!same) view.showFaults([]);
    showTheme(editing);
    view.showFiles(editing.files);
    for (const file of changed) view.setText(file, text[file]);
    showSaveLine(editing);
  }

  /** The open theme as the server has it; a failure is already handled here. */
  async function reread(theme: Editing) {
    const answer = await api.read(theme.themeId);
    if (editing !== theme) return { ok: false as const, error: "no_answer" as const };
    if (!answer.ok) fail(theme, answer.error);
    return answer;
  }

  function setFiles(theme: Editing, files: ThemeFileResponse[]): void {
    theme.files = files;
    view.showFiles(files);
  }

  /** Finds out what became of a save with no answer; `false` when saving cannot go on. */
  async function settle(theme: Editing): Promise<boolean> {
    if (!theme.unconfirmed) return true;
    const answer = await reread(theme);
    if (!answer.ok) return false;
    const { file, text } = theme.unconfirmed;
    theme.unconfirmed = undefined;
    const server = textsOf(answer.value);
    // Another tab that moved too means someone else wrote: taking the version would hide it.
    const landed =
      EDITED_FILES.every((each) => server[each] === (each === file ? text : theme.saved[each])) &&
      sameFiles(theme.files, answer.value.files, isEditedFile);
    if (landed) {
      theme.saved[file] = text;
      theme.version = answer.value.version;
      setFiles(theme, answer.value.files);
      setState(theme, answer.value.state);
      return true;
    }
    if (answer.value.version === theme.version) return true;
    stop(theme, "conflict");
    return false;
  }

  /** `undefined` once the server has `text`. */
  async function saveFile(
    theme: Editing,
    file: EditedFile,
    text: string,
  ): Promise<ApiFailure | undefined> {
    for (let resent = false; ; resent = true) {
      view.showSave({ name: "saving" });
      const answer = await api.save(theme.themeId, file, theme.version, text);
      if (editing !== theme) return "no_answer";
      if (answer.ok) {
        theme.version = answer.value.version;
        theme.saved[file] = text;
        setFiles(theme, withFile(theme.files, { name: file, size: new Blob([text]).size }));
        setState(theme, answer.value.state);
        return undefined;
      }
      const { error } = answer;
      // A refused second send may mean that the first one arrived late.
      const late = resent && error === "theme_changed";
      if (!unknownOutcome(error) && !late) {
        if (!rejectsText(error)) fail(theme, error);
        return error;
      }
      theme.unconfirmed = { file, text };
      if (error === "no_answer" || late) {
        if (!(await settle(theme))) return error;
        if (theme.saved[file] === text) return undefined;
        if (!resent) continue;
        theme.unconfirmed = { file, text };
      }
      view.showSave({ name: "not_saved", error });
      return error;
    }
  }

  /** Sends each changed file once; `false` when something was not written. */
  async function pass(theme: Editing): Promise<boolean> {
    if (theme.stopped || discarding || !(await settle(theme))) return false;
    let rejection: ApiFailure | undefined;
    for (const file of EDITED_FILES) {
      if (editing !== theme || theme.stopped || discarding) return false;
      const text = theme.text[file];
      if (text === theme.saved[file]) continue;
      if (new Blob([text]).size > MAX_THEME_FILE) {
        rejection = "file_too_large";
        continue;
      }
      sending = true;
      const error = await saveFile(theme, file, text).finally(() => (sending = false));
      if (error === undefined) continue;
      if (!rejectsText(error)) return false;
      rejection = error;
    }
    if (editing !== theme) return false;
    if (rejection) view.showSave({ name: "not_saved", error: rejection });
    else showSaveLine(theme);
    return rejection === undefined;
  }

  async function autosave(): Promise<void> {
    if (editing) await pass(editing);
  }

  /** Saves until nothing is left; `false` when something cannot be saved. */
  async function flush(): Promise<boolean> {
    cancelTimer();
    while (editing && isUnsaved(editing)) {
      if (!(await pass(editing))) return false;
    }
    return true;
  }

  /** Reads a theme into the editor, saving what is open first. */
  async function show(themeId: string): Promise<ActionOutcome> {
    const same = () => editing?.themeId === themeId;
    if (same() && typed()) return "done";
    if (!same() && !(await flush())) return "unsaved";
    const turn = visit;
    const answer = await api.read(themeId);
    if (turn !== visit) return "ignored";
    if (!answer.ok) {
      if (refused(answer.error)) sessionEnded();
      else if (answer.error === "not_found") themesChanged();
      return answer.error;
    }
    // Typed while reading: the same theme is left as it is, another one is saved first.
    while (typed()) {
      if (same()) return "done";
      if (!(await flush())) return "unsaved";
    }
    if (turn !== visit) return "ignored";
    load(answer.value);
    return "done";
  }

  const open = (themeId: string) => queue(() => show(themeId));

  function edit(file: EditedFile, text: string): void {
    const theme = editing;
    if (!theme || theme.state === "built_in") return;
    theme.text[file] = text;
    // While discarding, the reload that follows replaces what is typed.
    if (theme.stopped || discarding) return;
    if (isUnsaved(theme)) schedule();
    else cancelTimer();
    showSaveLine(theme);
  }

  function publish(): Promise<ActionOutcome> {
    const themeId = editing?.themeId;
    return queue(async () => {
      let theme = editing;
      if (!theme || theme.themeId !== themeId || theme.state === "built_in") return "ignored";
      view.showFaults([]);
      if (!(await flush())) return "unsaved";
      theme = editing;
      if (!theme) return "ignored";
      const answer = await api.publish(theme.themeId, theme.version);
      if (editing !== theme) return "ignored";
      if (!answer.ok) {
        const { error } = answer;
        if (error === "theme_faulty") view.showFaults(answer.faults ?? []);
        else if (error === "no_answer") {
          const read = await reread(theme);
          if (!read.ok) return error;
          if (read.value.version !== theme.version) {
            stop(theme, "conflict");
            return "theme_changed";
          }
          if (read.value.state !== "published") return error;
          setState(theme, "published");
          return "done";
        } else if (!unknownOutcome(error)) fail(theme, error);
        return error;
      }
      setState(theme, "published");
      return "done";
    });
  }

  async function drop(theme: Editing): Promise<ActionOutcome> {
    if (theme.stopped || !(await settle(theme))) return "unsaved";
    const base = theme.version;
    const answer = await api.discard(theme.themeId, base);
    if (editing !== theme) return "ignored";
    if (!answer.ok && answer.error !== "no_answer" && answer.error !== "not_found") {
      if (!unknownOutcome(answer.error)) fail(theme, answer.error);
      return answer.error;
    }
    // A 204 does not say whether the theme went too.
    const read = await api.read(theme.themeId);
    if (editing !== theme) return "ignored";
    if (!read.ok) {
      // Discarded for sure after a 204, so there is nothing to keep.
      if (answer.ok || read.error === "not_found") {
        close();
        themesChanged();
        if (refused(read.error)) navigate("/");
        return "done";
      }
      if (refused(read.error)) sessionEnded();
      return read.error;
    }
    // Published at the same address is this draft published by someone else.
    if (answer.ok || (read.value.state === "published" && read.value.version !== base)) {
      view.showFaults([]);
      load(read.value);
      themesChanged();
      return "done";
    }
    if (read.value.version === base) return "no_answer";
    stop(theme, "conflict");
    return "theme_changed";
  }

  function discard(): Promise<ActionOutcome> {
    const themeId = editing?.themeId;
    cancelTimer();
    // Set now, so that a save in flight is the last one.
    discarding = true;
    return queue(async () => {
      try {
        const theme = editing;
        if (!theme || theme.themeId !== themeId || theme.state === "built_in") return "ignored";
        return await drop(theme);
      } finally {
        discarding = false;
        if (editing && !editing.stopped && isUnsaved(editing)) schedule();
      }
    });
  }

  function renamed(theme: Editing, name: string): void {
    theme.name = name;
    showTheme(theme);
    themesChanged();
  }

  /** Applies to the theme, not to its text: nothing is saved or read over it. */
  function rename(name: string): Promise<ActionOutcome> {
    const themeId = editing?.themeId;
    return queue(async (): Promise<ActionOutcome> => {
      const theme = editing;
      if (!theme || theme.themeId !== themeId || theme.state === "built_in") return "ignored";
      // As the server keeps it.
      const wanted = name.trim().toLowerCase();
      const answer = await api.rename(theme.themeId, name);
      if (editing !== theme) return "ignored";
      if (answer.ok) {
        renamed(theme, wanted);
        return "done";
      }
      let { error } = answer;
      if (error === "no_answer") {
        // Only the name is taken from the read: a newer version would hide another's change.
        const read = await api.read(theme.themeId);
        if (editing !== theme) return "ignored";
        if (read.ok) {
          if (read.value.name !== theme.name) renamed(theme, read.value.name);
          return read.value.name === wanted ? "done" : error;
        }
        error = read.error;
      }
      if (refused(error)) sessionEnded();
      else if (error === "not_found") stop(theme, "deleted");
      return error;
    });
  }

  /** Someone else may have renamed it. Not queued: a dialog must not wait for an upload. */
  async function refreshName(): Promise<boolean> {
    const theme = editing;
    if (!theme) return false;
    const read = await api.read(theme.themeId);
    if (editing !== theme) return false;
    if (read.ok && read.value.name !== theme.name) renamed(theme, read.value.name);
    return true;
  }

  /** Takes whatever the theme holds, so nothing is saved first and no base is needed. */
  function destroy(): Promise<ActionOutcome> {
    const themeId = editing?.themeId;
    cancelTimer();
    discarding = true;
    return queue(async (): Promise<ActionOutcome> => {
      try {
        const theme = editing;
        if (!theme || theme.themeId !== themeId || theme.state === "built_in") return "ignored";
        const answer = await api.destroy(theme.themeId);
        if (editing !== theme) return "ignored";
        let error = answer.ok ? undefined : answer.error;
        if (error === "no_answer") {
          const read = await api.read(theme.themeId);
          if (editing !== theme) return "ignored";
          if (!read.ok && read.error === "not_found") error = "not_found";
          else if (!read.ok && refused(read.error)) error = read.error;
        }
        if (error === undefined || error === "not_found") {
          close();
          themesChanged();
          return "done";
        }
        if (refused(error)) sessionEnded();
        // The page then says what uses it.
        else if (error === "theme_in_use") themesChanged();
        return error;
      } finally {
        discarding = false;
        if (editing && !editing.stopped && isUnsaved(editing)) schedule();
      }
    });
  }

  /** `known` are the themes listed before, none of which can be the new one. */
  async function createDraft(
    request: CreateThemeRequest,
    known: string[],
  ): Promise<{ themeId: string; version?: string } | ApiFailure> {
    const answer = await api.create(request);
    if (answer.ok) return { themeId: answer.value.theme_id, version: answer.value.version };
    // A refused session is the caller's: leaving must not happen while files are counted.
    if (answer.error !== "no_answer") return answer.error;
    const listed = await api.list();
    // The server keeps names trimmed and in lower case.
    const found =
      listed.ok &&
      listed.value.themes.find(
        (theme) =>
          !known.includes(theme.theme_id) &&
          theme.name === request.name.trim().toLowerCase() &&
          theme.state === "draft",
      );
    return found ? { themeId: found.theme_id } : answer.error;
  }

  function create(name: string, copyOf: string, known: string[]): Promise<ActionOutcome> {
    if (creating) return Promise.resolve("ignored");
    creating = true;
    return queue(async (): Promise<ActionOutcome> => {
      if (!(await flush())) return "unsaved";
      const draft = await createDraft({ name, copy_of: copyOf }, known);
      if (typeof draft === "string") {
        if (refused(draft)) sessionEnded();
        return draft;
      }
      themesChanged();
      await show(draft.themeId);
      return "done";
    }).finally(() => (creating = false));
  }

  /** Counted from here on, so that leaving warns; the returned function ends it, once. */
  function startTransfer(): () => void {
    let open = true;
    transfers += 1;
    return () => {
      if (!open) return;
      open = false;
      transfers -= 1;
      view.showProgress();
    };
  }

  async function send(target: UploadTarget, files: File[], adding: boolean) {
    const total = files.length;
    return uploadFiles(api, target, files, (done) => view.showProgress({ done, total, adding }));
  }

  /** A new draft with these files; `created` runs once the draft exists. */
  function upload(
    name: string,
    files: File[],
    known: string[],
    created: () => void,
  ): Promise<UploadOutcome> {
    if (creating) return Promise.resolve({ outcome: "ignored" });
    creating = true;
    const finish = startTransfer();
    return queue(async (): Promise<UploadOutcome> => {
      if (!(await flush())) return { outcome: "unsaved" };
      const draft = await createDraft({ name }, known);
      if (typeof draft === "string") {
        finish();
        if (refused(draft)) sessionEnded();
        return { outcome: draft };
      }
      let { version } = draft;
      if (version === undefined) {
        const read = await api.read(draft.themeId);
        if (!read.ok) return { outcome: read.error };
        version = read.value.version;
      }
      created();
      themesChanged();
      const unset = settingsText(readSettings("{}"));
      const texts: Texts = { "login.html": "", "theme.css": "", "scene.js": "", "theme.json": unset };
      const target = { themeId: draft.themeId, version, files: [], texts };
      const result = await send(target, files, false);
      // Before the theme is read, which may leave the page.
      finish();
      const outcome = await show(draft.themeId);
      return { outcome, result };
    }).finally(() => {
      finish();
      creating = false;
    });
  }

  /** The open theme, saved and ready for a change of its files; else why not. */
  async function ready(themeId: string | undefined): Promise<Editing | "ignored" | "unsaved"> {
    const theme = editing;
    if (!theme || theme.themeId !== themeId || theme.state === "built_in") return "ignored";
    if (!(await flush()) || theme.stopped) return "unsaved";
    return editing === theme ? theme : "ignored";
  }

  /** What stopped a change of the files. Without an answer there is no text to try again. */
  function stopped(theme: Editing, error: ApiFailure | undefined): void {
    if (error && (refused(error) || error === "not_found" || error === "theme_changed")) {
      fail(theme, error);
    } else showSaveLine(theme);
  }

  function addFiles(chosen: File[]): Promise<UploadOutcome> {
    const themeId = editing?.themeId;
    const finish = startTransfer();
    return queue(async (): Promise<UploadOutcome> => {
      const theme = await ready(themeId);
      if (typeof theme === "string") return { outcome: theme };
      view.showSave({ name: "saving" });
      const target = { themeId: theme.themeId, version: theme.version, files: theme.files };
      const sent = chosen.filter((file) => !isEditedFile(file.name));
      const result = await send({ ...target, texts: theme.saved }, sent, true);
      for (const { name } of chosen.filter((file) => isEditedFile(file.name))) {
        result.failed.push({ name, reason: "code_file" });
      }
      // Before `stopped`, which may leave the page.
      finish();
      if (editing !== theme) return { outcome: "ignored" };
      theme.version = result.version;
      setFiles(theme, result.saved.reduce(withFile, theme.files));
      if (result.state) setState(theme, result.state);
      stopped(theme, result.stopped);
      return { outcome: "done", result };
    }).finally(finish);
  }

  function removeFile(name: string): Promise<ActionOutcome> {
    const themeId = editing?.themeId;
    const finish = startTransfer();
    return queue(async (): Promise<ActionOutcome> => {
      const theme = await ready(themeId);
      if (typeof theme === "string") return theme;
      view.showSave({ name: "saving" });
      const answer = await api.remove(theme.themeId, name, theme.version);
      // A lost answer: gone, and nothing else different, is done.
      const read = !answer.ok && answer.error === "no_answer" ? await api.read(theme.themeId) : null;
      finish();
      if (editing !== theme) return "ignored";
      const left = theme.files.filter((file) => file.name !== name);
      let error: ApiFailure | undefined;
      let change: (SavedThemeResponse & { files: ThemeFileResponse[] }) | undefined = answer.ok
        ? { ...answer.value, files: left }
        : undefined;
      if (!answer.ok) error = answer.error;
      if (read && !read.ok) error = read.error;
      else if (read && read.value.version !== theme.version) {
        const server = textsOf(read.value);
        const only =
          sameFiles(left, read.value.files, () => false) &&
          EDITED_FILES.every((each) => server[each] === theme.saved[each]);
        const { version, files } = read.value;
        // Only an own theme loses files, and that is never built in.
        const state = read.value.state as SavedThemeResponse["state"];
        if (only) change = { version, state, files };
        error = only ? undefined : "theme_changed";
      }
      if (change) {
        theme.version = change.version;
        setFiles(theme, change.files);
        setState(theme, change.state);
      }
      stopped(theme, error);
      return error ?? "done";
    }).finally(finish);
  }

  /** After a conflict: what was changed here is saved, the rest is read again. */
  function saveMine(): Promise<ActionOutcome> {
    return queue(async () => {
      const theme = editing;
      if (theme?.stopped !== "conflict") return "ignored";
      const answer = await reread(theme);
      if (!answer.ok) return answer.error;
      const server = textsOf(answer.value);
      for (const file of EDITED_FILES) {
        // Decided after the read, so that what was typed meanwhile counts as changed here.
        if (theme.text[file] === theme.saved[file] && theme.text[file] !== server[file]) {
          theme.text[file] = server[file];
          view.setText(file, server[file]);
        }
        theme.saved[file] = server[file];
      }
      theme.version = answer.value.version;
      setFiles(theme, answer.value.files);
      theme.stopped = undefined;
      theme.unconfirmed = undefined;
      setState(theme, answer.value.state);
      showSaveLine(theme);
      return (await flush()) ? "done" : "unsaved";
    });
  }

  /** Drops what was changed here; the page asks first. */
  function loadSaved(): Promise<ActionOutcome> {
    return queue(async () => {
      const theme = editing;
      if (!theme) return "ignored";
      const answer = await reread(theme);
      if (!answer.ok) return answer.error;
      view.showFaults([]);
      load(answer.value);
      return "done";
    });
  }

  return {
    open,
    edit,
    publish,
    discard,
    rename,
    refreshName,
    destroy,
    create,
    upload,
    addFiles,
    removeFile,
    saveMine,
    loadSaved,
    unsaved,
    /** Before signing out. */
    flush: () => queue(flush),
    /** Leaves the theme without saving; the page asks first. */
    abandon: close,
    hidden(): void {
      if (unsaved()) return;
      hiddenTheme = editing?.themeId ?? hiddenTheme;
      close();
    },
    async restored(persisted: boolean): Promise<void> {
      if (persisted && !editing && hiddenTheme) await open(hiddenTheme);
    },
  };
}
