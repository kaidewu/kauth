//! Drafts and published versions of own themes. Every change locks the row of the theme first
//! and reads its versions in a later statement: a statement that waited for the lock would
//! otherwise return the versions from before the wait.

use sqlx::PgConnection;
use uuid::Uuid;

use super::account::{THEME_NAME_CLAIM_LOCK, actor_refusal, claim_names};
use super::audit::{DeletedKind, keep_deleted_name};
use super::theme::{ThemeRow, event, theme_from_row};
use super::{DependencyError, PostgresStore, audit};
use crate::domain::{
    ActiveSession, AssetName, AuditOperation, CodeFile, MAX_OWN_THEMES, MAX_THEME, MAX_THEME_FILE,
    MAX_THEME_FILES, SETTINGS_FILE, StoredFile, ThemeDetail, ThemeDraft, ThemeFileName, ThemeFiles,
    ThemeName, ThemeRejection, ThemeSource, ThemeState, UploadedFile,
};

/// What a page is built from: the layout, the names of the files and the bytes of `theme.json`.
pub struct ThemeLayout {
    pub layout: String,
    pub names: Vec<String>,
    pub settings: Option<Vec<u8>>,
}

/// Which bodies a read of a theme brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bodies {
    Code,
    /// The SVG files too, which only a publish checks.
    Checked,
}

/// What a save left behind. `retired` is the address of the draft it replaced, if there was one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedFile {
    pub version: Uuid,
    pub state: ThemeState,
    pub retired: Option<Uuid>,
}

const LOCK_TO_COPY: &str = "SELECT name, built_in FROM themes WHERE id = $1 FOR SHARE";
const LOCK_TO_CHANGE: &str = "SELECT name, built_in FROM themes WHERE id = $1 FOR NO KEY UPDATE";
/// For a rename or a delete: `name` has a unique index, so a weaker lock would be raised halfway.
const LOCK_WHOLE: &str = "SELECT name, built_in FROM themes WHERE id = $1 FOR UPDATE";

struct LockedTheme {
    name: String,
    built_in: bool,
}

async fn lock(
    conn: &mut PgConnection,
    sql: &'static str,
    theme: Uuid,
) -> Result<Option<LockedTheme>, DependencyError> {
    let row: Option<(String, bool)> = sqlx::query_as(sql).bind(theme).fetch_optional(conn).await?;
    Ok(row.map(|(name, built_in)| LockedTheme { name, built_in }))
}

#[derive(Clone, Copy)]
struct Version {
    id: Uuid,
    address: Uuid,
}

#[derive(Default)]
struct Versions {
    draft: Option<Version>,
    published: Option<Version>,
}

impl Versions {
    /// What a change is based on.
    fn is_base(&self, base: Uuid) -> bool {
        let current = self.draft.or(self.published);
        current.is_some_and(|version| version.address == base)
    }
}

async fn versions(conn: &mut PgConnection, theme: Uuid) -> Result<Versions, DependencyError> {
    let rows: Vec<(String, Uuid, Uuid)> =
        sqlx::query_as("SELECT state, id, address FROM theme_versions WHERE theme_id = $1")
            .bind(theme)
            .fetch_all(conn)
            .await?;
    let mut versions = Versions::default();
    for (state, id, address) in rows {
        let version = Some(Version { id, address });
        match state.as_str() {
            "draft" => versions.draft = version,
            _ => versions.published = version,
        }
    }
    Ok(versions)
}

/// Why this theme cannot be changed from `base`, apart from the actor.
fn change_refusal(
    locked: Option<&LockedTheme>,
    versions: &Versions,
    base: Uuid,
) -> Option<ThemeRejection> {
    match locked {
        None => Some(ThemeRejection::UnknownTheme),
        Some(theme) if theme.built_in => Some(ThemeRejection::BuiltIn),
        Some(_) => (!versions.is_base(base)).then_some(ThemeRejection::Changed),
    }
}

async fn insert_draft(conn: &mut PgConnection, theme: Uuid) -> Result<Version, DependencyError> {
    let (id, address): (Uuid, Uuid) = sqlx::query_as(
        "INSERT INTO theme_versions (theme_id, state) VALUES ($1, 'draft') RETURNING id, address",
    )
    .bind(theme)
    .fetch_one(conn)
    .await?;
    Ok(Version { id, address })
}

/// Copied inside the database: the bodies never reach Kauth.
async fn copy_files(conn: &mut PgConnection, from: Uuid, to: Uuid) -> Result<(), DependencyError> {
    sqlx::query(
        "INSERT INTO theme_files (version_id, name, body) \
         SELECT $2, name, body FROM theme_files WHERE version_id = $1",
    )
    .bind(from)
    .bind(to)
    .execute(conn)
    .await?;
    Ok(())
}

async fn insert_files(
    conn: &mut PgConnection,
    version: Uuid,
    files: &[(&str, &[u8])],
) -> Result<(), DependencyError> {
    for (name, body) in files {
        sqlx::query("INSERT INTO theme_files (version_id, name, body) VALUES ($1, $2, $3)")
            .bind(version)
            .bind(name)
            .bind(body)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn delete_file(
    conn: &mut PgConnection,
    version: Uuid,
    name: &str,
) -> Result<(), DependencyError> {
    sqlx::query("DELETE FROM theme_files WHERE version_id = $1 AND name = $2")
        .bind(version)
        .bind(name)
        .execute(conn)
        .await?;
    Ok(())
}

/// The draft a change writes on: the one there is, under a new address, or a new copy of the
/// published version. `None` when the draft is no longer at `base`.
async fn draft_to_write(
    conn: &mut PgConnection,
    theme: Uuid,
    base: Uuid,
    found: &Versions,
) -> Result<Option<Version>, DependencyError> {
    let Some(draft) = found.draft else {
        let draft = insert_draft(conn, theme).await?;
        if let Some(published) = found.published {
            copy_files(conn, published.id, draft.id).await?;
        }
        return Ok(Some(draft));
    };
    let renamed: Option<Uuid> = sqlx::query_scalar(
        "UPDATE theme_versions SET address = gen_random_uuid() \
         WHERE id = $1 AND address = $2 RETURNING address",
    )
    .bind(draft.id)
    .bind(base)
    .fetch_optional(conn)
    .await?;
    Ok(renamed.map(|address| Version {
        id: draft.id,
        address,
    }))
}

/// What a change that wrote on `draft` leaves, `found` being what was there before it.
fn saved(draft: Version, found: &Versions, base: Uuid) -> SavedFile {
    SavedFile {
        version: draft.address,
        state: match found.published {
            Some(_) => ThemeState::Changed,
            None => ThemeState::Draft,
        },
        retired: found.draft.map(|_| base),
    }
}

impl PostgresStore {
    /// The theme and, for an own one, its draft or else its published version, as of one
    /// moment.
    pub async fn theme_detail(
        &self,
        theme: Uuid,
        bodies: Bodies,
    ) -> Result<Option<ThemeDetail>, DependencyError> {
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        let row: Option<ThemeRow> = sqlx::query_as(
            "SELECT id, name, built_in, \
             EXISTS (SELECT 1 FROM theme_versions v WHERE v.theme_id = t.id AND v.state = 'draft'), \
             EXISTS (SELECT 1 FROM theme_versions v \
             WHERE v.theme_id = t.id AND v.state = 'published') \
             FROM themes t WHERE id = $1",
        )
        .bind(theme)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let found = versions(&mut tx, theme).await?;
        let content = match found.draft.or(found.published) {
            None => None,
            Some(version) => {
                let rows: Vec<(String, i32, Option<Vec<u8>>)> = sqlx::query_as(
                    "SELECT name, octet_length(body), \
                     CASE WHEN name = ANY($2) OR ($3 AND name LIKE '%.svg') THEN body END \
                     FROM theme_files WHERE version_id = $1 ORDER BY name",
                )
                .bind(version.id)
                .bind(
                    [
                        CodeFile::ALL.map(CodeFile::as_str).as_slice(),
                        &[SETTINGS_FILE],
                    ]
                    .concat(),
                )
                .bind(bodies == Bodies::Checked)
                .fetch_all(&mut *tx)
                .await?;
                let files = rows.into_iter().map(|(name, size, body)| {
                    Ok(StoredFile {
                        name: ThemeFileName::parse(&name).ok_or(DependencyError::Other)?,
                        size: usize::try_from(size).map_err(|_| DependencyError::Other)?,
                        body,
                    })
                });
                Some(ThemeFiles {
                    version: version.address,
                    files: files.collect::<Result<_, DependencyError>>()?,
                })
            }
        };
        tx.commit().await?;
        let theme = theme_from_row(row)?;
        Ok(Some(ThemeDetail { theme, content }))
    }

    /// A new theme with a draft copied from the published version of the source, or from its
    /// draft when it has none.
    pub async fn create_theme(
        &self,
        actor: &ActiveSession,
        name: &ThemeName,
        source: ThemeSource<'_>,
    ) -> Result<Result<ThemeDraft, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, THEME_NAME_CLAIM_LOCK).await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let stored = match source {
            ThemeSource::Stored(theme) => {
                lock(&mut tx, LOCK_TO_COPY, theme).await?;
                let found = versions(&mut tx, theme).await?;
                found.published.or(found.draft).map(|version| version.id)
            }
            ThemeSource::BuiltIn(_) => None,
        };
        let (taken, own): (bool, i64) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM themes WHERE name = $1), \
             (SELECT count(*) FROM themes WHERE NOT built_in)",
        )
        .bind(name.as_str())
        .fetch_one(&mut *tx)
        .await?;
        let refused = if let Some(rejection) = actor_refused {
            Some(ThemeRejection::Account(rejection))
        } else if matches!(source, ThemeSource::Stored(_)) && stored.is_none() {
            Some(ThemeRejection::UnknownTheme)
        } else if taken {
            Some(ThemeRejection::NameTaken)
        } else {
            (own >= MAX_OWN_THEMES).then_some(ThemeRejection::LimitReached)
        };
        let created = match refused {
            Some(rejection) => Err(rejection),
            None => {
                let theme: Uuid =
                    sqlx::query_scalar("INSERT INTO themes (name) VALUES ($1) RETURNING id")
                        .bind(name.as_str())
                        .fetch_one(&mut *tx)
                        .await?;
                let draft = insert_draft(&mut tx, theme).await?;
                match source {
                    ThemeSource::BuiltIn(files) => {
                        insert_files(&mut tx, draft.id, files).await?;
                    }
                    ThemeSource::Stored(_) => {
                        let from = stored.ok_or(DependencyError::Other)?;
                        copy_files(&mut tx, from, draft.id).await?;
                    }
                }
                Ok(ThemeDraft {
                    theme,
                    version: draft.address,
                })
            }
        };
        let event = event(AuditOperation::ThemeCreate, actor, refused);
        let theme_id = created.ok().map(|draft| draft.theme);
        audit::record_for_theme(&mut tx, event, None, theme_id).await?;
        tx.commit().await?;
        Ok(created)
    }

    /// The address of the published version, if there is one.
    pub async fn published_address(&self, theme: Uuid) -> Result<Option<Uuid>, DependencyError> {
        let address = sqlx::query_scalar(
            "SELECT address FROM theme_versions WHERE theme_id = $1 AND state = 'published'",
        )
        .bind(theme)
        .fetch_optional(&self.pool)
        .await?;
        Ok(address)
    }

    /// Returns the new address of the draft. Not audited; a refusal writes nothing.
    pub async fn save_theme_file(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
        file: &UploadedFile<'_>,
    ) -> Result<Result<SavedFile, ThemeRejection>, DependencyError> {
        let body = file.body();
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let locked = lock(&mut tx, LOCK_TO_CHANGE, theme).await?;
        let found = versions(&mut tx, theme).await?;
        let refused = actor_refused
            .map(ThemeRejection::Account)
            .or_else(|| change_refusal(locked.as_ref(), &found, base))
            .or_else(|| (body.len() > MAX_THEME_FILE).then_some(ThemeRejection::TooLarge));
        if let Some(rejection) = refused {
            return Ok(Err(rejection));
        }
        let Some(draft) = draft_to_write(&mut tx, theme, base, &found).await? else {
            return Ok(Err(ThemeRejection::Changed));
        };
        if file.name() == CodeFile::Scene.as_str() && body.is_empty() {
            delete_file(&mut tx, draft.id, file.name()).await?;
        } else {
            sqlx::query(
                "INSERT INTO theme_files (version_id, name, body) VALUES ($1, $2, $3) \
                 ON CONFLICT (version_id, name) DO UPDATE SET body = EXCLUDED.body",
            )
            .bind(draft.id)
            .bind(file.name())
            .bind(body)
            .execute(&mut *tx)
            .await?;
        }
        let (count, size): (i64, i64) = sqlx::query_as(
            "SELECT count(*), coalesce(sum(octet_length(body)), 0)::bigint \
             FROM theme_files WHERE version_id = $1",
        )
        .bind(draft.id)
        .fetch_one(&mut *tx)
        .await?;
        if count > MAX_THEME_FILES as i64 {
            return Ok(Err(ThemeRejection::TooManyFiles));
        }
        if size > MAX_THEME as i64 {
            return Ok(Err(ThemeRejection::TooLarge));
        }
        tx.commit().await?;
        Ok(Ok(saved(draft, &found, base)))
    }

    /// As a save. Removing a file that is not there changes nothing and makes no draft.
    pub async fn remove_theme_file(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
        file: &AssetName,
    ) -> Result<Result<SavedFile, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let locked = lock(&mut tx, LOCK_TO_CHANGE, theme).await?;
        let found = versions(&mut tx, theme).await?;
        let refused = actor_refused
            .map(ThemeRejection::Account)
            .or_else(|| change_refusal(locked.as_ref(), &found, base));
        if let Some(rejection) = refused {
            return Ok(Err(rejection));
        }
        let current = found.draft.or(found.published);
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM theme_files WHERE version_id = $1 AND name = $2)",
        )
        .bind(current.map(|version| version.id))
        .bind(file.as_str())
        .fetch_one(&mut *tx)
        .await?;
        if !present {
            return Ok(Ok(SavedFile {
                version: base,
                state: match (found.draft, found.published) {
                    (Some(_), Some(_)) => ThemeState::Changed,
                    (None, Some(_)) => ThemeState::Published,
                    (_, None) => ThemeState::Draft,
                },
                retired: None,
            }));
        }
        let Some(draft) = draft_to_write(&mut tx, theme, base, &found).await? else {
            return Ok(Err(ThemeRejection::Changed));
        };
        delete_file(&mut tx, draft.id, file.as_str()).await?;
        tx.commit().await?;
        Ok(Ok(saved(draft, &found, base)))
    }

    /// `faulty` is what the checks said about the draft at `base`. `false` when there is no
    /// draft, which is not audited.
    pub async fn publish_theme(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
        faulty: bool,
    ) -> Result<Result<bool, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let locked = lock(&mut tx, LOCK_TO_CHANGE, theme).await?;
        let found = versions(&mut tx, theme).await?;
        let mut refused = actor_refused
            .map(ThemeRejection::Account)
            .or_else(|| change_refusal(locked.as_ref(), &found, base));
        if refused.is_none() {
            let Some(draft) = found.draft else {
                return Ok(Ok(false));
            };
            if faulty {
                refused = Some(ThemeRejection::Faulty);
            } else {
                // The published row goes first: a theme has one row for each state. It only
                // goes when the draft that replaces it is still the one at `base`.
                sqlx::query(
                    "DELETE FROM theme_versions WHERE theme_id = $1 AND state = 'published' \
                     AND EXISTS (SELECT 1 FROM theme_versions WHERE id = $2 AND address = $3)",
                )
                .bind(theme)
                .bind(draft.id)
                .bind(base)
                .execute(&mut *tx)
                .await?;
                let published = sqlx::query(
                    "UPDATE theme_versions SET state = 'published' \
                     WHERE id = $1 AND address = $2",
                )
                .bind(draft.id)
                .bind(base)
                .execute(&mut *tx)
                .await?;
                if published.rows_affected() == 0 {
                    refused = Some(ThemeRejection::Changed);
                }
            }
        }
        let event = event(AuditOperation::ThemePublish, actor, refused);
        let theme_id = locked.map(|_| theme);
        audit::record_for_theme(&mut tx, event, None, theme_id).await?;
        tx.commit().await?;
        Ok(refused.map_or(Ok(true), Err))
    }

    /// Drops the draft, and the theme with it when it was never published, which is the only
    /// case that is audited. `false` when there is no draft.
    pub async fn discard_draft(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        base: Uuid,
    ) -> Result<Result<bool, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let locked = lock(&mut tx, LOCK_WHOLE, theme).await?;
        let found = versions(&mut tx, theme).await?;
        let never_published = found.published.is_none() && found.draft.is_some();
        let name = locked
            .as_ref()
            .filter(|theme| !theme.built_in && never_published)
            .map(|theme| theme.name.as_str());
        let mut refused = actor_refused
            .map(ThemeRejection::Account)
            .or_else(|| change_refusal(locked.as_ref(), &found, base));
        if refused.is_none() {
            let Some(draft) = found.draft else {
                return Ok(Ok(false));
            };
            let dropped = sqlx::query("DELETE FROM theme_versions WHERE id = $1 AND address = $2")
                .bind(draft.id)
                .bind(base)
                .execute(&mut *tx)
                .await?;
            if dropped.rows_affected() == 0 {
                refused = Some(ThemeRejection::Changed);
            } else if let Some(name) = name {
                keep_deleted_name(&mut tx, DeletedKind::Theme, theme, name).await?;
                sqlx::query("DELETE FROM themes WHERE id = $1")
                    .bind(theme)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        if name.is_some() {
            let event = event(AuditOperation::ThemeDelete, actor, refused);
            audit::record_for_theme(&mut tx, event, None, Some(theme)).await?;
        } else if let Some(rejection) = refused {
            return Ok(Err(rejection));
        }
        tx.commit().await?;
        Ok(refused.map_or(Ok(true), Err))
    }

    /// Applies at once, without publishing. `false` for the name it already has, which is not
    /// audited.
    pub async fn rename_theme(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
        name: &ThemeName,
    ) -> Result<Result<bool, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        claim_names(&mut tx, THEME_NAME_CLAIM_LOCK).await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let locked = lock(&mut tx, LOCK_WHOLE, theme).await?;
        let mut refused = actor_refused
            .map(ThemeRejection::Account)
            .or_else(|| match &locked {
                None => Some(ThemeRejection::UnknownTheme),
                Some(theme) => theme.built_in.then_some(ThemeRejection::BuiltIn),
            });
        if refused.is_none() {
            if locked.as_ref().is_some_and(|old| old.name == name.as_str()) {
                return Ok(Ok(false));
            }
            let taken: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM themes WHERE name = $1)")
                    .bind(name.as_str())
                    .fetch_one(&mut *tx)
                    .await?;
            if taken {
                refused = Some(ThemeRejection::NameTaken);
            } else {
                sqlx::query("UPDATE themes SET name = $2 WHERE id = $1")
                    .bind(theme)
                    .bind(name.as_str())
                    .execute(&mut *tx)
                    .await?;
            }
        }
        let event = event(AuditOperation::ThemeRename, actor, refused);
        let theme_id = locked.map(|_| theme);
        audit::record_for_theme(&mut tx, event, None, theme_id).await?;
        tx.commit().await?;
        Ok(refused.map_or(Ok(true), Err))
    }

    /// Deletes an own theme that nothing uses, with its versions and files. Returns the
    /// addresses that are gone.
    ///
    /// An assignment locks its application, or the default, and then the theme. This locks the
    /// theme and only then looks at them, without a lock, so neither waits for the other.
    pub async fn delete_theme(
        &self,
        actor: &ActiveSession,
        theme: Uuid,
    ) -> Result<Result<Vec<Uuid>, ThemeRejection>, DependencyError> {
        let mut tx = self.pool.begin().await?;
        let actor_refused = actor_refusal(&mut tx, actor).await?;
        let locked = lock(&mut tx, LOCK_WHOLE, theme).await?;
        let found = versions(&mut tx, theme).await?;
        // Its own statement, so that it sees what the previous holder of the lock committed.
        let in_use: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM applications WHERE theme_id = $1) \
             OR EXISTS (SELECT 1 FROM default_theme WHERE theme_id = $1)",
        )
        .bind(theme)
        .fetch_one(&mut *tx)
        .await?;
        let refused = actor_refused
            .map(ThemeRejection::Account)
            .or_else(|| match &locked {
                None => Some(ThemeRejection::UnknownTheme),
                Some(theme) if theme.built_in => Some(ThemeRejection::BuiltIn),
                Some(_) => in_use.then_some(ThemeRejection::InUse),
            });
        if let (None, Some(old)) = (refused, &locked) {
            keep_deleted_name(&mut tx, DeletedKind::Theme, theme, &old.name).await?;
            sqlx::query("DELETE FROM themes WHERE id = $1")
                .bind(theme)
                .execute(&mut *tx)
                .await?;
        }
        let event = event(AuditOperation::ThemeDelete, actor, refused);
        let theme_id = locked.map(|_| theme);
        audit::record_for_theme(&mut tx, event, None, theme_id).await?;
        tx.commit().await?;
        let gone = [found.draft, found.published].into_iter().flatten();
        Ok(refused.map_or_else(|| Ok(gone.map(|version| version.address).collect()), Err))
    }

    /// A file of a draft or published version, by its public address.
    pub async fn theme_file(
        &self,
        version: Uuid,
        name: &str,
    ) -> Result<Option<Vec<u8>>, DependencyError> {
        let body = sqlx::query_scalar(
            "SELECT f.body FROM theme_files f JOIN theme_versions v ON v.id = f.version_id \
             WHERE v.address = $1 AND f.name = $2",
        )
        .bind(version)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        Ok(body)
    }

    /// `None` for a version without a layout.
    pub async fn theme_layout(
        &self,
        version: Uuid,
    ) -> Result<Option<ThemeLayout>, DependencyError> {
        let rows: Vec<(String, Option<Vec<u8>>)> = sqlx::query_as(
            "SELECT f.name, CASE WHEN f.name = $2 OR f.name = $3 THEN f.body END \
             FROM theme_files f JOIN theme_versions v ON v.id = f.version_id \
             WHERE v.address = $1 ORDER BY f.name",
        )
        .bind(version)
        .bind(CodeFile::Layout.as_str())
        .bind(SETTINGS_FILE)
        .fetch_all(&self.pool)
        .await?;
        let (mut layout, mut settings) = (None, None);
        let mut names = Vec::with_capacity(rows.len());
        for (name, body) in rows {
            if name == SETTINGS_FILE {
                settings = body;
            } else if let Some(body) = body {
                layout = Some(String::from_utf8(body).map_err(|_| DependencyError::Other)?);
            }
            names.push(name);
        }
        Ok(layout.map(|layout| ThemeLayout {
            layout,
            names,
            settings,
        }))
    }
}
