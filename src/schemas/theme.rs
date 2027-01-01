use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::ErrorCode;
use crate::domain::{
    CodeFile, Colour, ColourPair, Theme, ThemeAssignment, ThemeDraft, ThemeFault, ThemeFiles,
    ThemeOverview, ThemeSettings, ThemeState,
};

/// The body of both assignments.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignThemeRequest {
    pub theme_id: Uuid,
}

impl fmt::Debug for AssignThemeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AssignThemeRequest([redacted])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeStateResponse {
    BuiltIn,
    Draft,
    Published,
    Changed,
}

impl From<ThemeState> for ThemeStateResponse {
    fn from(state: ThemeState) -> Self {
        match state {
            ThemeState::BuiltIn => Self::BuiltIn,
            ThemeState::Draft => Self::Draft,
            ThemeState::Published => Self::Published,
            ThemeState::Changed => Self::Changed,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct ThemeResponse {
    pub theme_id: Uuid,
    pub name: String,
    pub state: ThemeStateResponse,
}

#[derive(Serialize, Deserialize)]
pub struct ThemeAssignmentResponse {
    pub client_id: Uuid,
    pub name: String,
    /// Null means the default.
    pub theme_id: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
pub struct ThemeOverviewResponse {
    pub themes: Vec<ThemeResponse>,
    pub default_theme_id: Uuid,
    pub applications: Vec<ThemeAssignmentResponse>,
}

impl fmt::Debug for ThemeOverviewResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ThemeOverviewResponse([redacted])")
    }
}

impl From<Theme> for ThemeResponse {
    fn from(theme: Theme) -> Self {
        Self {
            theme_id: theme.id,
            name: theme.name.as_str().to_owned(),
            state: theme.state.into(),
        }
    }
}

impl From<ThemeAssignment> for ThemeAssignmentResponse {
    fn from(assignment: ThemeAssignment) -> Self {
        Self {
            client_id: assignment.application_id,
            name: assignment.name.as_str().to_owned(),
            theme_id: assignment.theme_id,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateThemeRequest {
    pub name: String,
    /// Without it, the draft has no files.
    pub copy_of: Option<Uuid>,
}

impl fmt::Debug for CreateThemeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CreateThemeRequest([redacted])")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameThemeRequest {
    pub name: String,
}

impl fmt::Debug for RenameThemeRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RenameThemeRequest([redacted])")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ThemeDraftResponse {
    pub theme_id: Uuid,
    pub version: Uuid,
}

impl From<ThemeDraft> for ThemeDraftResponse {
    fn from(draft: ThemeDraft) -> Self {
        Self {
            theme_id: draft.theme,
            version: draft.version,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SavedThemeResponse {
    pub version: Uuid,
    pub state: ThemeStateResponse,
}

#[derive(Serialize, Deserialize)]
pub struct ThemeFileResponse {
    pub name: String,
    pub size: usize,
}

/// Null when unset, as every value of `ThemeSettingsResponse`.
#[derive(Serialize, Deserialize)]
pub struct ColourPairResponse {
    pub light: Option<String>,
    pub dark: Option<String>,
}

impl From<Option<ColourPair>> for ColourPairResponse {
    fn from(pair: Option<ColourPair>) -> Self {
        let text = |colour: Option<Colour>| colour.map(|colour| colour.as_str().to_owned());
        let (light, dark) = pair.map_or((None, None), |pair| (pair.light, pair.dark));
        Self {
            light: text(light),
            dark: text(dark),
        }
    }
}

/// The values of `theme.json`.
#[derive(Serialize, Deserialize)]
pub struct ThemeSettingsResponse {
    pub name: Option<String>,
    pub bg: ColourPairResponse,
    pub ink: ColourPairResponse,
    pub accent: ColourPairResponse,
    pub accent_ink: ColourPairResponse,
    pub field: ColourPairResponse,
    pub radius: Option<u8>,
}

impl From<ThemeSettings> for ThemeSettingsResponse {
    fn from(settings: ThemeSettings) -> Self {
        Self {
            name: settings.name.map(|name| name.as_str().to_owned()),
            bg: settings.bg.into(),
            ink: settings.ink.into(),
            accent: settings.accent.into(),
            accent_ink: settings.accent_ink.into(),
            field: settings.field.into(),
            radius: settings.radius,
        }
    }
}

/// A code file the theme does not have is empty.
#[derive(Serialize, Deserialize)]
pub struct ThemeDetailResponse {
    pub theme_id: Uuid,
    pub name: String,
    pub state: ThemeStateResponse,
    pub version: Uuid,
    pub files: Vec<ThemeFileResponse>,
    pub login_html: String,
    pub theme_css: String,
    pub scene_js: String,
    pub settings: ThemeSettingsResponse,
}

impl fmt::Debug for ThemeDetailResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ThemeDetailResponse([redacted])")
    }
}

impl ThemeDetailResponse {
    pub fn new(theme: &Theme, content: &ThemeFiles) -> Self {
        let code = |wanted: CodeFile| {
            let mut files = content.files.iter();
            let found = files.find(|file| file.name.as_str() == wanted.as_str());
            let body = found.and_then(|file| file.body.as_deref());
            String::from_utf8_lossy(body.unwrap_or_default()).into_owned()
        };
        let files = content.files.iter().map(|file| ThemeFileResponse {
            name: file.name.as_str().to_owned(),
            size: file.size,
        });
        Self {
            theme_id: theme.id,
            name: theme.name.as_str().to_owned(),
            state: theme.state.into(),
            version: content.version,
            files: files.collect(),
            login_html: code(CodeFile::Layout),
            theme_css: code(CodeFile::Style),
            scene_js: code(CodeFile::Scene),
            settings: content.settings().into(),
        }
    }
}

/// `detail` repeats at most 64 characters of the file.
#[derive(Serialize, Deserialize)]
pub struct ThemeFaultResponse {
    pub file: String,
    pub line: usize,
    pub fault: String,
    pub detail: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ThemeFaultyResponse {
    pub error: ErrorCode,
    pub faults: Vec<ThemeFaultResponse>,
}

impl From<Vec<ThemeFault>> for ThemeFaultyResponse {
    fn from(faults: Vec<ThemeFault>) -> Self {
        let faults = faults.into_iter().map(|found| ThemeFaultResponse {
            file: found.file,
            line: found.line,
            fault: found.fault.as_str().to_owned(),
            detail: found.fault.detail().map(str::to_owned),
        });
        Self {
            error: ErrorCode::ThemeFaulty,
            faults: faults.collect(),
        }
    }
}

impl From<ThemeOverview> for ThemeOverviewResponse {
    fn from(overview: ThemeOverview) -> Self {
        Self {
            themes: overview.themes.into_iter().map(Into::into).collect(),
            default_theme_id: overview.default_theme,
            applications: overview.applications.into_iter().map(Into::into).collect(),
        }
    }
}
