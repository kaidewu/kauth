use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use uuid::Uuid;

use super::built_in_themes::{BuiltInTheme, built_in_themes};
use super::theme_cache::{CacheError, CacheKey, Loaded, ThemeCache};
use crate::domain::{
    ActiveSession, AssetName, CodeFile, FileRefusal, NOSTROMO, PageAssets, SETTINGS_FILE,
    StoredFile, ThemeDetail, ThemeDraft, ThemeFault, ThemeFileName, ThemeFiles, ThemeName,
    ThemeOverview, ThemePageError, ThemeRef, ThemeRejection, ThemeSettings, ThemeSource,
    ThemeState, UploadedFile, assemble, check_theme, compile_layout, scene_document,
};
use crate::storage::{
    Bodies, Dependencies, DependencyError, PostgresStore, SavedFile, SharedDependencies,
};

const LAYOUT_FILE: &str = "login.html";
const STYLE_FILE: &str = "theme.css";
const SCENE_FILE: &str = "scene.js";
/// Made from `theme.json`, never stored: an upload of this name is refused by its type.
const BASICS_FILE: &str = "basics.css";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ThemeError {
    #[error("rejected: {}", .0.as_str())]
    Rejected(ThemeRejection),
    #[error("unavailable: {0}")]
    Unavailable(DependencyError),
    #[error("busy")]
    Busy,
}

impl From<CacheError> for ThemeError {
    fn from(error: CacheError) -> Self {
        match error {
            CacheError::Busy => Self::Busy,
            CacheError::Load(error) => unavailable(error),
        }
    }
}

pub struct ThemeFile {
    pub content_type: &'static str,
    pub body: Bytes,
}

/// How long an administrator's read or publish waits for the one before it.
const READ_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PublishError {
    #[error(transparent)]
    Theme(#[from] ThemeError),
    #[error("theme_faulty")]
    Faulty(Vec<ThemeFault>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreviewError {
    #[error(transparent)]
    Theme(#[from] ThemeError),
    #[error("theme_faulty")]
    Faulty(Vec<ThemeFault>),
    #[error("theme_preview_failed")]
    Page,
}

#[derive(Debug)]
enum PageFault {
    Layout(Vec<ThemeFault>),
    Shell(ThemePageError),
}

/// A theme as read, with the permit that bounds how many are held in memory.
pub struct ThemeRead {
    pub detail: ThemeDetail,
    _permit: OwnedSemaphorePermit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedDraft {
    pub version: Uuid,
    pub state: ThemeState,
}

pub struct ThemeService {
    dependencies: SharedDependencies,
    cache: ThemeCache,
    reads: Arc<Semaphore>,
}

impl ThemeService {
    pub fn new(dependencies: SharedDependencies) -> Self {
        Self {
            dependencies,
            cache: ThemeCache::default(),
            reads: Arc::new(Semaphore::new(1)),
        }
    }

    /// A new theme with a draft that copies `copy_of`, or with no files.
    pub async fn create(
        &self,
        actor: &ActiveSession,
        name: &ThemeName,
        copy_of: Option<Uuid>,
    ) -> Result<ThemeDraft, ThemeError> {
        let mut built_in = built_in_themes().iter();
        let built_in = built_in.find(|theme| Some(theme.theme) == copy_of);
        let files: Vec<(&str, &[u8])> = built_in.map_or_else(Vec::new, |theme| {
            let names = theme.names();
            names
                .filter_map(|name| Some((name, theme.file(name)?)))
                .collect()
        });
        let source = match copy_of {
            Some(theme) if built_in.is_none() => ThemeSource::Stored(theme),
            _ => ThemeSource::BuiltIn(&files),
        };
        let draft = self
            .dependencies()?
            .postgres
            .create_theme(actor, name, source)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        tracing::info!(event = "theme_created", actor_id = %actor.account_id, theme_id = %draft.theme);
        Ok(draft)
    }

    /// The theme with its files; those of a built-in one come from the binary.
    pub async fn read(&self, theme: Uuid) -> Result<ThemeRead, ThemeError> {
        let permit = self.read_permit().await?;
        let mut detail = self
            .detail(theme, Bodies::Code)
            .await?
            .ok_or(ThemeError::Rejected(ThemeRejection::UnknownTheme))?;
        if detail.content.is_none() {
            let mut built_in = built_in_themes().iter();
            let found = built_in.find(|built_in| built_in.theme == theme);
            let found = found.ok_or_else(|| unavailable(DependencyError::Other))?;
            detail.content = Some(built_in_files(found)?);
        }
        Ok(ThemeRead {
            detail,
            _permit: permit,
        })
    }

    /// The page of the theme at `base`, assembled as the real one is but never cached.
    pub async fn preview(
        &self,
        theme: Uuid,
        base: Uuid,
        shell: &Path,
    ) -> Result<String, PreviewError> {
        let read = self.read(theme).await?;
        let content = read.detail.content.as_ref();
        let content = content.ok_or_else(|| unavailable(DependencyError::Other))?;
        if content.version != base {
            return Err(ThemeError::Rejected(ThemeRejection::Changed).into());
        }
        let layout = content.files.iter();
        let layout = layout
            .filter(|file| file.name.as_str() == LAYOUT_FILE)
            .find_map(|file| file.body.as_deref())
            .unwrap_or_default();
        let layout = String::from_utf8_lossy(layout);
        let names: Vec<&str> = content.files.iter().map(|f| f.name.as_str()).collect();
        let failed = |kind| {
            tracing::error!(event = "theme_preview_failed", theme_id = %theme, kind);
            PreviewError::Page
        };
        let shell = tokio::fs::read_to_string(shell).await;
        let shell = shell.map_err(|_| failed("shell_unreadable"))?;
        let basics = content.settings().css().is_some();
        build_page(&shell, &layout, &names, basics, content.version).map_err(|fault| match fault {
            PageFault::Layout(faults) => PreviewError::Faulty(faults),
            PageFault::Shell(error) => failed(error.as_str()),
        })
    }

    /// Writes one file of the draft, over the version at `base`.
    pub async fn save(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
        file: &UploadedFile<'_>,
    ) -> Result<SavedDraft, ThemeError> {
        let saved = self
            .dependencies()?
            .postgres
            .save_theme_file(actor, theme, base, file)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        Ok(self.settle(saved))
    }

    /// Removes a font or an image from the draft, over the version at `base`.
    pub async fn remove(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
        file: &AssetName,
    ) -> Result<SavedDraft, ThemeError> {
        let saved = self
            .dependencies()?
            .postgres
            .remove_theme_file(actor, theme, base, file)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        Ok(self.settle(saved))
    }

    /// Checks the draft at `base` and publishes it. Without a draft, nothing happens.
    pub async fn publish(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
    ) -> Result<(), PublishError> {
        let _permit = self.read_permit().await?;
        // Anything but the files at `base` counts as faulty. Storage refuses it for what it is
        // first, so that nothing is published unchecked.
        let detail = self.detail(theme, Bodies::Checked).await?;
        let content = detail.and_then(|detail| detail.content);
        let checked = content.filter(|files| files.version == base);
        let faults = checked.as_ref().map(check_theme);
        let faulty = faults.as_ref().is_none_or(|faults| !faults.is_empty());
        let store = &self.dependencies()?.postgres;
        // Only this publish can replace it: another one would take the draft at `base`.
        let replaced = store.published_address(theme).await.map_err(unavailable)?;
        let published = store
            .publish_theme(actor, theme, base, faulty)
            .await
            .map_err(unavailable)?;
        match published {
            Ok(false) => Ok(()),
            Ok(true) => {
                if let Some(replaced) = replaced {
                    self.cache.forget(replaced);
                }
                tracing::info!(event = "theme_published", actor_id = %actor.account_id, theme_id = %theme);
                Ok(())
            }
            Err(ThemeRejection::Faulty) => {
                denied(ThemeRejection::Faulty, actor.account_id);
                Err(PublishError::Faulty(faults.unwrap_or_default()))
            }
            Err(rejection) => Err(denied(rejection, actor.account_id).into()),
        }
    }

    pub async fn discard(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
    ) -> Result<(), ThemeError> {
        let discarded = self
            .dependencies()?
            .postgres
            .discard_draft(actor, theme, base)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        if discarded {
            self.cache.forget(base);
            tracing::info!(event = "theme_draft_discarded", actor_id = %actor.account_id, theme_id = %theme);
        }
        Ok(())
    }

    pub async fn rename(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        name: &ThemeName,
    ) -> Result<(), ThemeError> {
        let renamed = self
            .dependencies()?
            .postgres
            .rename_theme(actor, theme, name)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        if renamed {
            tracing::info!(event = "theme_renamed", actor_id = %actor.account_id, theme_id = %theme);
        }
        Ok(())
    }

    pub async fn delete(&self, actor: &ActiveSession, theme: Uuid) -> Result<(), ThemeError> {
        let gone = self
            .dependencies()?
            .postgres
            .delete_theme(actor, theme)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        for address in gone {
            self.cache.forget(address);
        }
        tracing::info!(event = "theme_deleted", actor_id = %actor.account_id, theme_id = %theme);
        Ok(())
    }

    fn settle(&self, saved: SavedFile) -> SavedDraft {
        if let Some(retired) = saved.retired {
            self.cache.forget(retired);
        }
        SavedDraft {
            version: saved.version,
            state: saved.state,
        }
    }

    async fn detail(&self, theme: Uuid, bodies: Bodies) -> Result<Option<ThemeDetail>, ThemeError> {
        self.dependencies()?
            .postgres
            .theme_detail(theme, bodies)
            .await
            .map_err(unavailable)
    }

    async fn read_permit(&self) -> Result<OwnedSemaphorePermit, ThemeError> {
        match timeout(READ_WAIT, Arc::clone(&self.reads).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(ThemeError::Busy),
        }
    }

    pub async fn list(&self) -> Result<ThemeOverview, ThemeError> {
        self.dependencies()?
            .postgres
            .theme_overview()
            .await
            .map_err(unavailable)
    }

    pub async fn assign(
        &self,
        actor: &ActiveSession,
        application: Uuid,
        theme: Option<Uuid>,
    ) -> Result<(), ThemeError> {
        let changed = self
            .dependencies()?
            .postgres
            .set_application_theme(actor, application, theme)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        if changed {
            tracing::info!(
                event = "application_theme_changed",
                actor_id = %actor.account_id,
                application_id = %application
            );
        }
        Ok(())
    }

    pub async fn assign_default(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
    ) -> Result<(), ThemeError> {
        let changed = self
            .dependencies()?
            .postgres
            .set_default_theme(actor, theme)
            .await
            .map_err(unavailable)?
            .map_err(|rejection| denied(rejection, actor.account_id))?;
        if changed {
            tracing::info!(event = "default_theme_changed", actor_id = %actor.account_id);
        }
        Ok(())
    }

    /// The themed page, or `None` for today's page: Nostromo, or a failure, which is logged.
    pub async fn page(&self, theme: ThemeRef, shell: &Path) -> Option<Bytes> {
        let ThemeRef { theme, version } = theme;
        if theme == NOSTROMO {
            return None;
        }
        let source = match version {
            Some(address) => Source::Stored(address),
            None => {
                let mut built_in = built_in_themes().iter();
                let Some(found) = built_in.find(|built_in| built_in.theme == theme) else {
                    page_failed(theme, "unknown_theme");
                    return None;
                };
                Source::BuiltIn(found)
            }
        };
        let key = CacheKey::Page(source.address(), shell.to_owned());
        let (dependencies, shell) = (self.dependencies.clone(), shell.to_owned());
        let load = move || load_page(dependencies, theme, source, shell);
        match self.cache.get_or_load(key, load).await {
            Ok(page) => page,
            Err(CacheError::Busy) => {
                tracing::warn!(event = "theme_page_failed", theme_id = %theme, kind = "busy");
                None
            }
            Err(CacheError::Load(error)) => {
                page_failed(theme, error.as_str());
                None
            }
        }
    }

    pub async fn file(
        &self,
        version: Uuid,
        name: &ThemeFileName,
    ) -> Result<Option<ThemeFile>, ThemeError> {
        let Some(content_type) = name.content_type() else {
            return Ok(None);
        };
        let mut built_in = built_in_themes().iter();
        let body = match built_in.find(|theme| theme.version == version) {
            Some(theme) => theme.file(name.as_str()).map(Bytes::from_static),
            None => {
                let dependencies = self.dependencies.clone();
                let name = name.as_str().to_owned();
                let key = CacheKey::File(version, name.clone());
                let load = move || async move {
                    let store = postgres(&dependencies)?;
                    let body = if name == BASICS_FILE {
                        let settings = store.theme_file(version, SETTINGS_FILE).await?;
                        basics_css(settings.as_deref()).map(String::into_bytes)
                    } else {
                        store.theme_file(version, &name).await?
                    };
                    Ok(body.map_or(Loaded::Missing, |body| Loaded::Found(body, Vec::new())))
                };
                self.cache.get_or_load(key, load).await?
            }
        };
        Ok(body.map(|body| ThemeFile { content_type, body }))
    }

    /// The document that runs the scene of a theme version, or `None` when it has none.
    pub async fn scene(&self, version: Uuid) -> Result<Option<Bytes>, ThemeError> {
        let mut built_in = built_in_themes().iter();
        if let Some(theme) = built_in.find(|theme| theme.version == version) {
            let script = theme.file(SCENE_FILE);
            return Ok(script.map(|script| Bytes::from(scene_document(script))));
        }
        let dependencies = self.dependencies.clone();
        let load = move || async move {
            let store = postgres(&dependencies)?;
            let script = store.theme_file(version, SCENE_FILE).await?;
            Ok(script.map_or(Loaded::Missing, |script| {
                Loaded::Found(scene_document(&script).into_bytes(), Vec::new())
            }))
        };
        Ok(self
            .cache
            .get_or_load(CacheKey::Scene(version), load)
            .await?)
    }

    fn dependencies(&self) -> Result<&Dependencies, ThemeError> {
        self.dependencies
            .get()
            .ok_or_else(|| unavailable(DependencyError::Other))
    }
}

/// Where the files of a page are.
#[derive(Clone, Copy)]
enum Source {
    Stored(Uuid),
    BuiltIn(&'static BuiltInTheme),
}

impl Source {
    fn address(self) -> Uuid {
        match self {
            Self::Stored(address) => address,
            Self::BuiltIn(theme) => theme.version,
        }
    }
}

fn built_in_files(theme: &BuiltInTheme) -> Result<ThemeFiles, ThemeError> {
    let files = theme.names().map(|name| {
        let body = theme.file(name).unwrap_or_default();
        Ok(StoredFile {
            name: ThemeFileName::parse(name).ok_or_else(|| unavailable(DependencyError::Other))?,
            size: body.len(),
            body: (CodeFile::parse(name).is_some() || name == SETTINGS_FILE).then(|| body.to_vec()),
        })
    });
    Ok(ThemeFiles {
        version: theme.version,
        files: files.collect::<Result<_, ThemeError>>()?,
    })
}

fn postgres(dependencies: &SharedDependencies) -> Result<&PostgresStore, DependencyError> {
    let dependencies = dependencies.get().ok_or(DependencyError::Other)?;
    Ok(&dependencies.postgres)
}

fn page_failed(theme: Uuid, kind: &'static str) {
    tracing::error!(event = "theme_page_failed", theme_id = %theme, kind);
}

/// Failures are logged here, so that one that is kept is said once.
async fn load_page(
    dependencies: SharedDependencies,
    theme: Uuid,
    source: Source,
    shell: PathBuf,
) -> Result<Loaded, DependencyError> {
    let failed = |kind| {
        page_failed(theme, kind);
        Ok(Loaded::Failed)
    };
    let (layout, names, basics) = match source {
        Source::Stored(address) => {
            match postgres(&dependencies)?.theme_layout(address).await? {
                Some(found) => {
                    let basics = basics_css(found.settings.as_deref());
                    (found.layout, found.names, basics)
                }
                // Perhaps an address retired a moment ago: not kept.
                None => {
                    page_failed(theme, "no_layout");
                    return Ok(Loaded::Missing);
                }
            }
        }
        Source::BuiltIn(built_in) => {
            let layout = built_in.file(LAYOUT_FILE);
            let Some(layout) = layout.and_then(|body| std::str::from_utf8(body).ok()) else {
                return failed("layout");
            };
            let names = built_in.names().map(str::to_owned).collect();
            // No built-in theme sets a value.
            (layout.to_owned(), names, None)
        }
    };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let address = source.address();
    let shell = tokio::fs::read_to_string(shell).await;
    let built = build_page(
        shell.as_deref().unwrap_or_default(),
        &layout,
        &names,
        basics.is_some(),
        address,
    );
    let page = match built {
        Err(PageFault::Layout(_)) => return failed("layout"),
        _ if shell.is_err() => {
            page_failed(theme, "shell_unreadable");
            return Ok(Loaded::Missing);
        }
        Err(PageFault::Shell(error)) => return failed(error.as_str()),
        Ok(page) => page,
    };
    let (style, scene) = (names.contains(&STYLE_FILE), names.contains(&SCENE_FILE));
    let mut others = Vec::new();
    // Kept with the page, so that a flood of unknown addresses cannot keep a new version
    // without its style. A failure here does not fail the page.
    if let Source::Stored(_) = source {
        let store = postgres(&dependencies)?;
        if style && let Ok(Some(body)) = store.theme_file(address, STYLE_FILE).await {
            others.push((CacheKey::File(address, STYLE_FILE.to_owned()), body));
        }
        if let Some(body) = basics {
            let key = CacheKey::File(address, BASICS_FILE.to_owned());
            others.push((key, body.into_bytes()));
        }
        if scene && let Ok(Some(script)) = store.theme_file(address, SCENE_FILE).await {
            let document = scene_document(&script).into_bytes();
            others.push((CacheKey::Scene(address), document));
        }
    }
    Ok(Loaded::Found(page.into_bytes(), others))
}

fn basics_css(settings: Option<&[u8]>) -> Option<String> {
    ThemeSettings::parse(settings?).ok()?.css()
}

/// The shell joined with the layout, naming the files the theme has at `address`.
fn build_page(
    shell: &str,
    layout: &str,
    names: &[&str],
    basics: bool,
    address: Uuid,
) -> Result<String, PageFault> {
    let (before, after) = compile_layout(layout, names, address).map_err(PageFault::Layout)?;
    let assets = PageAssets {
        styles: [
            (basics, BASICS_FILE),
            (names.contains(&STYLE_FILE), STYLE_FILE),
        ]
        .into_iter()
        .filter(|(has, _)| *has)
        .map(|(_, file)| format!("/theme-files/{address}/{file}"))
        .collect(),
        scene: names
            .contains(&SCENE_FILE)
            .then(|| format!("/theme-files/{address}/scene")),
    };
    assemble(shell, (&before, &after), &assets).map_err(PageFault::Shell)
}

fn denied(rejection: ThemeRejection, actor: Uuid) -> ThemeError {
    tracing::info!(
        event = "theme_change_denied",
        reason = rejection.as_str(),
        actor_id = %actor
    );
    ThemeError::Rejected(rejection)
}

/// The log line of a file refused before it reaches storage. Never its name or content.
pub fn file_refused(refusal: FileRefusal, actor: &ActiveSession) {
    tracing::info!(
        event = "theme_change_denied",
        reason = refusal.as_str(),
        actor_id = %actor.account_id
    );
}

fn unavailable(error: DependencyError) -> ThemeError {
    tracing::warn!(event = "theme_unavailable", kind = error.as_str());
    ThemeError::Unavailable(error)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::build_page;

    #[test]
    fn a_preview_is_the_real_page_but_for_its_script() {
        let address = Uuid::from_u128(7);
        let names = ["login.html", "theme.css", "scene.js"];
        let layout = "<main>{{sign-in}}</main>";
        for (real, preview, script) in [
            (
                include_str!("../../web/login-sign-in.html"),
                include_str!("../../web/login-preview-sign-in.html"),
                "/src/sign-in.ts",
            ),
            (
                include_str!("../../web/login-denied.html"),
                include_str!("../../web/login-preview-denied.html"),
                "/src/denied.ts",
            ),
        ] {
            let real = build_page(real, layout, &names, true, address).expect("real");
            let preview = build_page(preview, layout, &names, true, address).expect("preview");
            let basics = format!("/theme-files/{address}/basics.css");
            let at = |file: &str| real.find(file).expect("linked");
            assert!(at(&basics) < at("/theme.css"));
            assert_eq!(preview, real.replace(script, "/src/login-preview.ts"));
            let style = format!("/theme-files/{address}/theme.css");
            let scene = format!("content=\"/theme-files/{address}/scene\"");
            assert!(preview.contains(&style) && preview.contains(&scene));
        }
    }
}
