import { createSessionApi } from "./api/session";
import { createThemesApi } from "./api/themes";
import { mountSessionMenu } from "./session-menu";
import { createThemeEditorFlow } from "./theme-editor-flow";
import { createThemePreviewFlow, whenResponsive } from "./theme-preview-flow";
import { createThemesFlow } from "./themes-flow";
import { createThemeEditorView } from "./views/theme-editor";
import { createThemePreviewView } from "./views/theme-preview";
import { createThemesView } from "./views/themes";

const navigate = (path: "/") => location.replace(path);
const api = createThemesApi(fetch);
const view = createThemesView(document);
const warn = (event: BeforeUnloadEvent) => event.preventDefault();
const editorView = createThemeEditorView(document, {
  choose: view.choose,
  themeIds: view.themeIds,
  // Listening only while something is unsaved keeps the back/forward cache otherwise.
  changed: () =>
    editor.unsaved()
      ? window.addEventListener("beforeunload", warn)
      : window.removeEventListener("beforeunload", warn),
});
const flow = createThemesFlow({
  api,
  navigate,
  view: {
    ...view,
    // The editor's delete depends on the same list.
    showOverview: (overview) => {
      view.showOverview(overview);
      editorView.showUses(overview);
    },
  },
  unsaved: () => editor.unsaved(),
});
const previewView = createThemePreviewView(document, editorView.goTo, editorView.resolved);
const preview = createThemePreviewFlow({
  api,
  look: previewView.look(),
  view: previewView,
  storage: () => sessionStorage,
  settled: whenResponsive,
});
previewView.bind(preview);
const editor = createThemeEditorFlow({
  api,
  navigate,
  view: { ...editorView, showPreview: preview.show },
  themesChanged: () => void flow.refresh(),
});
editorView.bind(editor);

view.onSave((choice) => void flow.save(choice));
view.onOpen((themeId) => void editorView.open(themeId));
window.addEventListener("pagehide", () => {
  preview.pageHidden();
  editor.hidden();
  flow.hidden();
});
window.addEventListener("pageshow", async (event) => {
  preview.pageShown();
  await flow.restored(event.persisted);
  await editor.restored(event.persisted);
});

// Before the menu's own listener: what is unsaved is saved, or given up, first.
const signOut = document.getElementById("sign-out")!;
signOut.addEventListener("click", (event) => {
  if (!editor.unsaved()) return;
  event.stopImmediatePropagation();
  void editorView.leaving().then((leave) => {
    if (leave) signOut.click();
  });
});

void flow.load();
void mountSessionMenu(document, createSessionApi(fetch), navigate);
